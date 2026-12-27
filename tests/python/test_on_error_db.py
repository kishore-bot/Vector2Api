"""`@on_error` and the database: the request is rolled back before the method
runs, and the method may write in a transaction of its own.

Needs the modules db and sqlite, as the tests of `once`."""

import os
from dataclasses import dataclass

import pytest

from conftest import make_tables
from vector2 import App, Conflict, VectorError, command, on_error, query, service, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key  # noqa: E402


class Line(Model, table="on_error_line"):
    id: int = key()
    text: str


class Broke(Exception):
    pass


@unit
class Lines:
    @db
    def put(self, text: str) -> Line:
        return add(Line(text=text))

    @db
    def held(self) -> list[Line]:
        return find(Line, order=Line.id, limit=100)

    @command(path="/", public=True)
    async def write(self) -> str:
        await self.put("from the request")
        raise Broke()

    @query(public=True)
    async def all(self) -> list[str]:
        return [line.text for line in await self.held()]


@service
class Faults:
    @db
    def held(self) -> list[Line]:
        return find(Line, limit=100)

    @db
    def note(self, text: str) -> Line:
        return add(Line(text=text))

    @on_error(Broke)
    async def broke(self, error: Broke) -> VectorError:
        seen = len(await self.held())
        await self.note(f"saw {seen}")
        return Conflict(f"saw {seen}")


async def test_the_request_is_rolled_back_first(serving, tmp_path):
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/on_error_test.db"\n'
    )
    await make_tables(App(Lines, config=config, provide=[Faults]), tmp_path)
    async with serving(App(Lines, config=config, provide=[Faults])) as (client, _):
        reply = await client.call("POST", "/lines")
        assert (reply.status, reply.json["error"]["message"]) == (409, "saw 0"), reply.text
        assert (await client.call("GET", "/lines/all")).json == ["saw 0"]
