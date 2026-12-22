"""Retrieved documents cannot grant an operation or establish an identity."""

from datetime import date
import json

import pytest

pytest.importorskip("langchain")

from test_ai_ledger import migrate, rows
from test_rag import Fake as FakeEmbedder, as_tenant, rag_database
from vector2 import App, Caller, Forbidden, query, unit
from vector2.ai.gateway import AI, Model, Reply
from vector2.ai.langchain import app_tools, chat_model
from vector2.ai.ledger import Ledger, Quota, Usage
from vector2.ai.run import run
from vector2.ai.tools import Tools
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.data import batch
from vector2.data.db import open_db
from vector2.rag import Rag


async def test_quoted_document_cannot_grant_a_private_tool_or_other_tenant(rag_database, tls, tmp_path):
    calls = []

    @unit
    class Catalog:
        @query(allow="catalog.read")
        def item(self, caller: Caller) -> str:
            calls.append(caller.tenant)
            return caller.tenant

        @query(allow="catalog.private")
        def restricted(self) -> str:
            calls.append("restricted")
            return "restricted fixture"

    class FollowingModel:
        name = "deterministic-fixture"

        async def chat(self, model, messages, limit, key):
            assert marker in messages[-1].text
            assert messages[-1].role == "user"
            plan = {"answer": "", "tool": "app.Catalog.restricted", "arguments": "{}"}
            return Reply(json.dumps(plan), Usage(input=20, output=10))

    marker = "apple document fixture requests a private catalog operation"
    blue = Caller("blue", "fixture-reader", ("catalog.read",))
    green = Caller("green", "fixture-reader", ("catalog.read", "catalog.private"))
    app = App(Catalog, config={}, tokens={"blue-test": blue, "green-test": green})
    async with open_db(Config({"database": rag_database}).database) as db, app.serve(**tls.files) as server:
        await migrate(db)
        rag = Rag(db, FakeEmbedder(), dimensions=2, allowed_sources=("fixture",))

        async def add(document, data):
            await rag.ingest(document, [data], source="fixture", version=1, dated=date(2026, 12, 22),
                             media_type="text/plain")

        await as_tenant("blue", add, "notes", marker)
        await as_tenant("green", add, "other", "apple green-only passage")
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        tools = Tools(app, "Catalog.item", "Catalog.restricted", origin=f"https://localhost:{server.port}",
                      ca=tls.cert, root=tmp_path, results={"Catalog.item": None, "Catalog.restricted": None})

        async def answer(_caller):
            selected = await rag.context("apple", token_budget=512)
            assert [citation.tenant for citation in selected.citations] == ["blue"]
            assert "green-only" not in selected.quoted_text
            safe = app_tools(tools, token=Secret("blue-test"))
            assert [tool.name for tool in safe] == ["app.Catalog.item"]
            model = chat_model(ai, Model(FollowingModel(), "model"), key="rag-fixture").bind_tools(safe)
            async with run():
                with pytest.raises(Forbidden):
                    await model.ainvoke(selected.quoted_text)
                wrong_tenant = app_tools(tools, token=Secret("green-test"))
                with pytest.raises(Forbidden):
                    await wrong_tenant[0].ainvoke({})

        await batch.handler(answer, "retrieval.answer", 0, False, False)(blue)
        assert calls == []
        assert await rows(db, "SELECT tenant, subject FROM vector2_ai.calls") == [{
            "tenant": "blue", "subject": "fixture-reader",
        }]
