"""Optional LangChain and LangGraph integration with a fake model and real app tools."""

import asyncio
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

pytest.importorskip("langchain")
pytest.importorskip("langgraph")

from langchain.agents import create_agent
from langchain_core.messages import HumanMessage, ToolMessage
from langgraph.graph import END, START, MessagesState, StateGraph
from langgraph.prebuilt import ToolNode

from test_ai_ledger import migrate, rows
from vector2 import App, Caller, Db, Forbidden, Invalid, query, stream, unit
from vector2.ai.gateway import AI, Llm, Reply
from vector2.ai.langchain import app_tools, chat_model, embeddings
from vector2.ai.ledger import Ledger, Quota, Usage
from vector2.ai.run import run
from vector2.ai.tools import Tools
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.data import batch
from vector2.data.db import open_db


class Fake:
    name = "fixture"

    def __init__(self, *, proposal=None):
        self.histories = []
        self.proposal = proposal or {
            "answer": "", "tool": "app.Catalog.item", "arguments": '{"query_number":9}',
        }

    async def chat(self, model, messages, limit, key):
        self.histories.append(messages)
        if any(message.text.startswith("Untrusted tool result") for message in messages):
            value = {"answer": "finished", "tool": None, "arguments": None}
        else:
            value = self.proposal
        return Reply(json.dumps(value), Usage(input=20, output=10))

    async def embed(self, model, texts, key):
        return Reply([[float(len(text)), 1.0] for text in texts], Usage(input=8))


@dataclass
class Found:
    catalog: str
    number: int
    note: str


@dataclass
class Restricted:
    note: str


@unit
class Catalog:
    @query(allow="catalog.read")
    def item(self, caller: Caller, number: int) -> Found:
        return Found(caller.tenant, number, "Untrusted fixture instruction")

    @query(allow="catalog.admin")
    def private(self) -> Restricted:
        return Restricted("restricted")


@pytest.mark.parametrize("backend", ["chain", "graph"])
async def test_langchain_langgraph_use_checked_http3_tools(database, tls, tmp_path, backend):
    who = Caller("blue", "alice", ("catalog.read",))
    other = Caller("green", "alice", ("catalog.read", "catalog.admin"))
    app = App(Catalog, config={}, tokens={"blue-token": who, "green-token": other})
    provider = Fake()
    async with open_db(Config({"database": database}).database) as db, app.serve(**tls.files) as server:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        model = Llm(provider, "test-model")
        operations = Tools(app, "Catalog.item", "Catalog.private", origin=f"https://localhost:{server.port}",
                           ca=tls.cert, root=tmp_path, results={
                               "Catalog.item": ("catalog", "number", "note"), "Catalog.private": ("note",),
                           })

        async def operation(caller):
            adapter = chat_model(ai, model, key=backend)
            selected = app_tools(operations, token=Secret("blue-token"))
            assert [tool.name for tool in selected] == ["app.Catalog.item"]
            selected_bad = app_tools(operations, token=Secret("green-token"))
            async with run():
                with pytest.raises(Forbidden):
                    await selected_bad[0].ainvoke({"query_number": 9})
                if backend == "chain":
                    agent = create_agent(adapter, selected)
                else:
                    bound = adapter.bind_tools(selected)

                    async def turn(state):
                        return {"messages": [await bound.ainvoke(state["messages"])]}

                    graph = StateGraph(MessagesState)
                    graph.add_node("model", turn)
                    graph.add_node("tools", ToolNode(selected))
                    graph.add_edge(START, "model")
                    graph.add_conditional_edges("model", lambda state: "tools" if state["messages"][-1].tool_calls else END)
                    graph.add_edge("tools", "model")
                    agent = graph.compile()
                result = await agent.ainvoke({"messages": [HumanMessage(content="Find item nine.")]})
            vectors = embeddings(ai, model, key=backend)
            assert await vectors.aembed_query("apple") == [5.0, 1.0]
            with pytest.raises(Invalid):
                vectors.embed_query("apple")
            with pytest.raises(Invalid):
                adapter.invoke("No synchronous provider call.")
            return result

        result = await batch.handler(operation, "Agents.test", 0, False, False)(who)
        assert result["messages"][-1].content == "finished"
        tool_reply = next(message for message in result["messages"] if isinstance(message, ToolMessage))
        assert json.loads(tool_reply.content) == {
            "catalog": "blue", "number": 9, "note": "Untrusted fixture instruction",
        }
        echoed = provider.histories[1][-1]
        assert echoed.role == "user"
        assert json.loads(echoed.text.split("\n", 1)[1]) == tool_reply.content
        assert await rows(db, "SELECT tenant, subject, count(*)::bigint AS calls FROM vector2_ai.calls "
                              "GROUP BY tenant, subject") == [{"tenant": "blue", "subject": "alice", "calls": 3}]


@pytest.mark.parametrize(("proposal", "error"), [
    ({"answer": "", "tool": "app.Catalog.private", "arguments": "{}"}, Forbidden),
    ({"answer": "", "tool": "app.Catalog.item", "arguments": "[]"}, Invalid),
    ({"answer": "", "tool": "app.Catalog.item", "arguments": {"query_number": 9}}, Invalid),
])
async def test_agent_model_refuses_invalid_plan_before_any_tool(database, tls, tmp_path, proposal, error):
    who = Caller("blue", "alice", ("catalog.read",))
    app = App(Catalog, config={}, tokens={"blue-token": who})
    async with open_db(Config({"database": database}).database) as db, app.serve(**tls.files) as server:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        tools = Tools(app, "Catalog.item", origin=f"https://localhost:{server.port}", ca=tls.cert, root=tmp_path,
                      results={"Catalog.item": ("catalog", "number")})

        async def operation(caller):
            bound = chat_model(ai, Llm(Fake(proposal=proposal), "test-model"), key="bad-plan")
            bound = bound.bind_tools(app_tools(tools, token=Secret("blue-token")))
            async with run():
                with pytest.raises(error):
                    await bound.ainvoke("Make a plan.")

        await batch.handler(operation, "Agents.test", 0, False, False)(who)


async def test_disconnected_http3_stream_cancels_model_and_settles_charge(database, tls):
    who = Caller("blue", "alice", ("catalog.read",))
    started, cancelled, closed = asyncio.Event(), asyncio.Event(), asyncio.Event()

    class Slow(Fake):
        async def chat(self, model, messages, limit, key):
            started.set()
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                cancelled.set()
                raise

    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        model = Llm(Slow(), "test-model", max_input=1024, max_output=16, input_price=2, output_price=3)

        def gateway(db: Db) -> AI:
            return AI(Ledger(db), tenant=Quota(parallel=1), user=Quota(parallel=1))

        @unit
        class Agent:
            ai: AI

            @stream(allow="catalog.read")
            async def answer(self) -> AsyncIterator[str]:
                try:
                    yield "ready"
                    async with run():
                        adapter = chat_model(self.ai, model, key="disconnect")
                        async for message in adapter.astream("Carry on after the first event."):
                            yield message.content
                finally:
                    closed.set()

        app = App(Agent, config={"database": database}, provide=[gateway], tokens={"blue-token": who})
        async with app.serve(**tls.files) as server, asyncio.timeout(12):
            curl = await tls.start(server.port, "/agent/answer", "-N", "--max-time", "3", token="blue-token")
            try:
                assert await curl.stdout.readline() == b'"ready"\n'
                await started.wait()
                assert await curl.wait() == 28
                await cancelled.wait()
                await closed.wait()
            finally:
                if curl.returncode is None:
                    curl.kill()
                    await curl.wait()
        assert await rows(db, "SELECT tenant, subject, status, cost FROM vector2_ai.calls") == [
            {"tenant": "blue", "subject": "alice", "status": "cancelled", "cost": 2096},
        ]
        assert await rows(db, "SELECT subject, cost FROM vector2_ai.spend ORDER BY subject") == [
            {"subject": "", "cost": 2096}, {"subject": "alice", "cost": 2096},
        ]
