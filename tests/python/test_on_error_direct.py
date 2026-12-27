"""`@on_error` and the errors of routes that the engine answers without Python.

SQLite needs VECTOR2_TEST_ONLY_DB (the modules are built)."""

import asyncio
import logging
import os
import subprocess
import sys

import pytest

from conftest import TCP, make_tables

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

APP = '''from dataclasses import dataclass

from vector2 import App, Call, Caller, Invalid, command, on_error, query, service, unit
from vector2.db import Model, add, db, get, key


class Item(Model, table="on_error_direct"):
    id: int = key()
    count: int


@dataclass
class New:
    count: int


@dataclass
class Even:
    count: int

    def __post_init__(self):
        if self.count % 2:
            raise ValueError("count is odd")


TOKENS = {"ann": Caller("acme", "ann")}


@unit(path="/items")
class Items:
    @db
    @command(path="/", public=True)
    def make(self, new: New) -> Item:
        return add(Item(count=new.count))

    @db
    @query(path="/{id}", public=True)
    def one(self, id: int) -> Item:
        return get(Item, id)

    @db
    @command(path="/even", public=True)
    def even(self, new: Even) -> Item:
        return add(Item(count=new.count))

    @command(path="/once", once=True)
    async def once(self, new: New) -> int:
        return new.count


@dataclass
class Said:
    handler: str
    fields: list[str]


@service
class Words:
    @on_error(Invalid, status=400)
    def invalid(self, error: Invalid, call: Call) -> Said:
        return Said(call.handler, [f"{one.place}.{one.field}:{one.rule}" for one in error.fields])
'''


@pytest.fixture
def made(tmp_path, monkeypatch):
    config = (f'{TCP}[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\n'
              f'name = "{tmp_path.as_posix()}/direct_test.db"\n')
    source = f"{APP}\n\napp = App(Items, config={config!r}, provide=[Words], tokens=TOKENS)\nplain = App(Items, config={config!r}, tokens=TOKENS)\n"
    (tmp_path / "direct_app.py").write_text(source, encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    sys.modules.pop("direct_app", None)
    import direct_app

    return direct_app, tmp_path


async def test_wrong_input_of_a_route_without_python(made, serving):
    module, folder = made
    done = subprocess.run([sys.executable, "-m", "vector2", "explain", "direct_app:app"], cwd=folder,
                          capture_output=True, text=True)
    assert "POST /items: without Python" in done.stdout, done.stdout + done.stderr
    assert "GET /items/{id}: without Python" in done.stdout, done.stdout
    # A class with a check of its own is built in Python, so the check runs.
    assert "POST /items/even: through Python" in done.stdout, done.stdout
    await make_tables(module.app, folder)
    async with serving(module.app) as (client, _):
        assert (await client.call("POST", "/items", {"count": 1})).status == 200
        reply = await client.call("POST", "/items", {"count": "x"})
        assert (reply.status, reply.json) == (400, {"handler": "Items.make", "fields": ["body.count:type"]}), reply.text
        reply = await client.call("GET", "/items/abc")
        assert (reply.status, reply.json["fields"]) == (400, ["path.id:type"]), reply.text
        reply = await client.call("POST", "/items/even", {"count": 3})
        assert (reply.status, reply.json["fields"]) == (400, ["body.:check"]), reply.text
        # Not found is no wrong input, and neither is a key used twice.
        assert (await client.call("GET", "/items/999999")).status == 404
        keyed = {"idempotency-key": "k-1", **client.bearer("ann")}
        assert (await client.call("POST", "/items/once", {"count": 1}, keyed)).status == 200
        reply = await client.call("POST", "/items/once", {"count": 2}, keyed)
        assert (reply.status, reply.error) == (422, "E_IDEMPOTENCY_KEY"), reply.text


async def test_a_500_without_python_has_the_id_of_its_log_line(made, serving, caplog):
    module, folder = made
    await make_tables(module.plain, folder)
    async with serving(module.plain) as (client, _):
        # In a process of its own: two SQLite libraries in one process break each other's locks.
        drop = "import sqlite3, sys; sqlite3.connect(sys.argv[1]).execute('drop table on_error_direct')"
        subprocess.run([sys.executable, "-c", drop, folder / "direct_test.db"], check=True)
        with caplog.at_level(logging.ERROR, logger="vector2"):
            reply = await client.call("POST", "/items", {"count": 1})
            await asyncio.sleep(0.1)
        assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
        request = reply.headers["x-request-id"]
        assert "module call failed" in caplog.text and f"request {request}" in caplog.text, caplog.text
