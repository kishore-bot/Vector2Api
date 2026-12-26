"""Only fake updates and local app operations may run in these tests."""

import asyncio
import os
import sys
from pathlib import Path
from typing import Annotated

import pytest

import vector2
from vector2 import App, Caller, Flow, MaxLen, agent_flow, command, query, stream, unit
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.devtools.mcp import operations as mcp_operations
from vector2.devtools.guard.policy import Policy
from vector2.cli.dashboard_data import graph as dashboard_graph
from vector2.devtools.guard.guard import Guard
from vector2.devtools.guard.store import activity, approve, preview
from vector2.devtools.mcp.project import inspect_project
from vector2.core.errors import CliError, DeadlineExceeded, Overloaded


async def test_fake_langgraph_stream_cancels_when_reader_leaves(tls, monkeypatch):
    graph_module = pytest.importorskip("langgraph.graph")
    monkeypatch.setenv("LANGSMITH_TRACING", "false")
    monkeypatch.setenv("LANGCHAIN_TRACING_V2", "false")
    entered = asyncio.Event()
    stopped = asyncio.Event()

    async def fake(state: dict):
        entered.set()
        try:
            await asyncio.sleep(60)
            return {"reply": "fake"}
        finally:
            stopped.set()

    builder = graph_module.StateGraph(dict)
    builder.add_node("fake", fake)
    builder.add_edge(graph_module.START, "fake")
    builder.add_edge("fake", graph_module.END)
    graph = builder.compile()

    @unit(path="/")
    class Agents:
        @stream(public=True, path="/answer")
        async def answer(self) -> Flow[str]:
            yield "accepted"
            async for _ in agent_flow(graph, {"question": "fixture"}):
                yield "fake"

    async with App(Agents, config={}).serve(**tls.files) as server:
        reader = await tls.start(server.port, "/answer", "--no-buffer", "--max-time", "1")
        assert await asyncio.wait_for(reader.stdout.readline(), 3) == b'"accepted"\n'
        await asyncio.wait_for(entered.wait(), 3)
        await reader.communicate()
        assert reader.returncode == 28
        await asyncio.wait_for(stopped.wait(), 3)


async def test_fake_langgraph_yields_an_actual_graph_update(tls, monkeypatch):
    graph_module = pytest.importorskip("langgraph.graph")
    monkeypatch.setenv("LANGSMITH_TRACING", "false")
    monkeypatch.setenv("LANGCHAIN_TRACING_V2", "false")

    async def fake(_state: dict):
        return {"reply": "fake answer"}

    builder = graph_module.StateGraph(dict)
    builder.add_node("fake", fake)
    builder.add_edge(graph_module.START, "fake")
    builder.add_edge("fake", graph_module.END)
    graph = builder.compile()

    @unit(path="/")
    class Agents:
        @stream(public=True, path="/answer")
        async def answer(self) -> Flow[str]:
            async for update in agent_flow(graph, {"question": "test"}):
                yield update["fake"]["reply"]

    async with App(Agents, config={}).serve(**tls.files) as server:
        assert (await tls.get(server.port, "/answer")).json == "fake answer"


async def test_agent_iterator_bound_and_close():
    closed = False

    class Agent:
        async def astream(self, inputs):
            nonlocal closed
            try:
                for value in range(inputs["count"]):
                    yield value
            finally:
                closed = True

    with pytest.raises(Overloaded):
        async for _ in agent_flow(Agent(), {"count": 5}, items=2):
            pass
    assert closed


async def test_agent_deadline_closes_an_independent_iterator():
    class Source:
        started = closed = False

        async def __anext__(self):
            self.started = True
            await asyncio.sleep(0.2)
            return "too late"

        async def aclose(self):
            self.closed = True

    source = Source()

    class Agent:
        def astream(self, inputs):
            return source

    flow = agent_flow(Agent(), {}, deadline="10ms")
    assert not source.started
    with pytest.raises(DeadlineExceeded):
        async for _ in flow:
            pytest.fail("agent produced an update after its deadline")
    assert source.started and source.closed


@pytest.fixture
def app_tools():
    @unit
    class Items:
        @query(public=True)
        def read(self, number: int) -> int:
            return number

        @command(public=True)
        def record(self) -> int:
            return 1

        @query(allow="items:read")
        def secret(self) -> int:
            return 1

    app = App(Items, config={}, tokens={"fixture-token": Caller("test-tenant", "test-user")})

    def build(selected=("Items.read", "Items.record"), *, url="https://localhost:4422", level="write"):
        return mcp_operations.AppTools(app, selected, url=url, ca="ca.pem", token=None, level=level)

    return build


def test_mcp_levels_and_explicit_selection(app_tools):
    assert app_tools(level="read").tools == []
    assert [tool["name"] for tool in app_tools(level="execute").tools] == ["app.Items.read"]
    assert [tool["name"] for tool in app_tools().tools] == ["app.Items.read", "app.Items.record"]
    for selected in (("Items.read", "Items.read"), ("Items.secret",), ("Items.unknown",)):
        with pytest.raises(CliError):
            app_tools(selected)


@pytest.mark.parametrize("origin", ["https://example.invalid:4422", "http://localhost:4422",
                                     "https://localhost:4422/path", "https://localhost"])
def test_mcp_configuration_accepts_only_local_https_origins(app_tools, origin):
    with pytest.raises(CliError, match="local HTTPS"):
        app_tools(url=origin)


def test_mcp_parameter_and_response_limits(app_tools, monkeypatch):
    def call(method, url, headers, body, ca, timeout, *, max_body_bytes):
        assert method == "GET" and url.endswith("?number=7")
        assert ca == "ca.pem" and timeout == 5 and max_body_bytes == 65536
        assert headers == [] and body == b""
        return 200, [], b"7"

    monkeypatch.setattr(mcp_operations._native, "call", call)
    tools = app_tools()
    assert tools.call("app.Items.read", {"query_number": 7}) == {"value": 7}
    assert tools.call("app.Items.read", {"query_number": 7, "extra": "discard"})["code"] == "E_VALIDATION"
    assert tools.call("app.Items.read", {"query_number": "1" * 65536})["code"] == "E_TOO_LARGE"


async def test_native_bounded_client_refuses_large_app_response(tls):
    @unit(path="/")
    class Example:
        @query(public=True, path="/reply")
        def reply(self) -> Annotated[str, MaxLen(70000)]:
            return "a" * 66000

    async with App(Example, config={}).serve(**tls.files) as server:
        args = ("GET", f"https://localhost:{server.port}/reply", [], b"", tls.cert, 5)
        status, _, answer = await asyncio.to_thread(mcp_operations._native.call, *args)
        assert status == 200 and len(answer) > 65536
        with pytest.raises(OSError, match="answer exceeds"):
            await asyncio.to_thread(mcp_operations._native.call, *args, max_body_bytes=65536)


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_mcp_approved_guard_denial_blocks_dispatch(tmp_path):
    (tmp_path / "vector.guard.toml").write_text('deny_tools = ["call_operation"]\n', encoding="utf-8")
    approve(tmp_path, preview(tmp_path)["digest"])
    guard = Guard(tmp_path, Policy(level="write"))
    assert not guard.operation_visible()
    assert guard.operation_access(True)["decision"] == "DENY"
    assert any(row["action"] == "call_operation" and row["decision"] == "DENY" for row in activity(tmp_path))


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_agent_metadata_uses_declarations_only(tmp_path):
    @unit
    class Reports:
        @stream(public=True)
        def updates(self) -> Flow[str]:
            return agent_flow(None, {"private": "fixture-input"})

    app = App(Reports, config={})
    assert "Streaming handlers" in explain(app)
    assert "## Agent integration" in render(app)
    (tmp_path / "app.py").write_text(
        "from vector2 import agent_flow as flow\n"
        "def updates():\n    return flow(None, {'private': 'fixture-input'})\n",
        encoding="utf-8",
    )
    metadata = inspect_project(tmp_path)
    guard = Guard(tmp_path, Policy()).check("live")
    labels = dashboard_graph(tmp_path, "routes")
    assert metadata["agent_streams"] is guard["agent_streams"] is True
    assert "Agents  streaming handlers" in labels
    assert "fixture-input" not in str((metadata, guard, labels))


async def test_official_mcp_client_lists_calls_and_audits_application_permissions(tls, tmp_path):
    client_python = os.environ.get("VECTOR_TEST_MCP_PYTHON")
    if not client_python:
        pytest.skip("Set VECTOR_TEST_MCP_PYTHON to the independent client interpreter.")
    app_file = tmp_path / "app.py"
    app_file.write_text(
        "from vector2 import App, Caller, query, unit\n"
        "@unit\nclass Inventory:\n"
        "    @query(allow='items:read')\n"
        "    def read(self, caller: Caller, number: int) -> str:\n"
        "        return f'{caller.tenant}:{number}'\n"
        "    @query(allow='items:private')\n"
        "    def private(self) -> str:\n"
        "        return 'inaccessible'\n"
        "app = App(Inventory, config={}, tokens={'fixture-bound-token': Caller('first', 'actor', ('items:read',))})\n",
        encoding="utf-8",
    )
    from vector2.api.load import load_app

    app = load_app(str(app_file))
    async with app.serve(**tls.files) as server:
        executable = str(Path(sys.executable).with_name("vector"))
        env = dict(os.environ)
        env.pop("PYTHONPATH", None)
        # The folder vector2 was loaded from: the source tree or the installed wheel.
        env["VECTOR_MCP_SERVER_PYTHONPATH"] = str(Path(vector2.__file__).resolve().parents[1])
        process = await asyncio.create_subprocess_exec(
            client_python, Path(__file__).with_name("agents_mcp_client.py"), tmp_path,
            f"https://localhost:{server.port}", tls.cert, executable,
            env=env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        async with asyncio.timeout(25):
            _, error = await process.communicate()
        assert process.returncode == 0, error.decode()
        events = activity(tmp_path)
        assert any(row["action"] == "call_operation" and row["decision"] == "DENY"
                   and row["stage"] == "result" for row in events)
        assert "first" not in str(events) and "fixture-bound-token" not in str(events)
