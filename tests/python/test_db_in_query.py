"""A `@query` that calls a `@db` function which writes: a mistake of the app. The log
says it with the names; the client hears only of an error, and nothing is written.

SQLite, when VECTOR2_TEST_ONLY_DB says that the modules are built."""

import os

import pytest

from conftest import TCP, file_app, make_tables
from vector2 import command, query, together, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, count, db, key  # noqa: E402


class Seen(Model, table="iq_seen"):
    id: int = key()


@unit(path="/links")
class Links:
    @db
    def secret_counter(self) -> int:
        return add(Seen()).id

    @db
    def all(self) -> int:
        return count(Seen)

    @query(path="/open", public=True)
    async def open(self) -> int:
        return await self.secret_counter()

    @command(path="/beside", public=True)
    async def beside(self) -> int:
        return (await together(self.all(), self.secret_counter()))[0]

    @query(path="/count", public=True)
    async def number(self) -> int:
        return await self.all()


async def test_the_client_does_not_read_the_names_of_the_app(serving, tmp_path, monkeypatch, caplog):
    monkeypatch.chdir(tmp_path)
    config = f'{TCP}[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/iq_test.db"\n'
    app = file_app(tmp_path, config, Links)
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        for method, path, why in (("GET", "open", "use @command"), ("POST", "beside", "await it alone")):
            caplog.clear()
            reply = await client.call(method, f"/links/{path}")
            assert (reply.status, reply.json["error"]["code"]) == (500, "E_INTERNAL"), reply.text
            assert "secret_counter" not in reply.text and "Links" not in reply.text, reply.text
            assert "Links.secret_counter writes" in caplog.text and why in caplog.text, caplog.text
        assert (await client.call("GET", "/links/count")).json == 0
