"""`set_many` in a second database, and of a model with `audit=True`.

The first needs VECTOR2_TEST_ONLY_DB, the audit log PostgreSQL: VECTOR2_TEST_DB
and VECTOR2_TEST_DB_CONFIG, as `test_audit.py`."""

import os
import subprocess
from dataclasses import dataclass

import pytest

from conftest import own_database
from vector2 import App, Caller, _loop, command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key, set_many, version  # noqa: E402

ADDRESS, LINES = own_database("v2_set_many_more_test")


class Slot(Model, tenant=True, audit=True, table="sm_slot"):
    id: int = key()
    tenant_id: str
    position: int
    rev: int = version()


@dataclass
class SlotMove:
    id: int
    position: int


@dataclass
class SlotMoves:
    moves: list[SlotMove]


@unit(path="/slots")
class Slots:
    @db
    def put(self, position: int) -> Slot:
        return add(Slot(position=position))

    @db
    def move(self, moves: list[SlotMove]) -> None:
        set_many(Slot, moves)

    @command(path="/make/{position}")
    async def make(self, position: int) -> int:
        return (await self.put(position)).id

    @command(path="/move")
    async def do_move(self, new: SlotMoves) -> None:
        await self.move(new.moves)


def sql(text: str) -> str:
    done = subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text],
                          check=True, capture_output=True, text=True)
    return done.stdout.strip()


@pytest.mark.skipif(not ADDRESS, reason="VECTOR2_TEST_DB is not set")
async def test_each_changed_row_has_its_entry_and_a_refused_call_none(serving, tmp_path):
    sql("drop schema public cascade")
    sql("create schema public")
    config = (f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "postgres"]\n'
              f'[db]\n{LINES}\n')

    def app() -> App:
        return App(Slots, config=config, tokens={"ana": Caller("one", "ana")})

    from test_set_many import migrate

    await migrate(app(), tmp_path)
    async with serving(app()) as (client, _):
        headers = client.bearer("ana")
        ids = [(await client.call("POST", f"/slots/make/{n}", headers=headers)).json for n in (1, 2)]
        body = {"moves": [{"id": ids[0], "position": 8}, {"id": ids[1], "position": 9}]}
        assert (await client.call("POST", "/slots/move", body, headers)).status in (200, 204)
        body = {"moves": [{"id": ids[0], "position": 100}, {"id": 0, "position": 100}]}
        assert (await client.call("POST", "/slots/move", body, headers)).status == 404
    found = sql("select action, key, actor from v2_audit where model='Slot' order by seq").splitlines()
    assert found == [f"add|{ids[0]}|ana", f"add|{ids[1]}|ana", f"change|{ids[0]}|ana", f"change|{ids[1]}|ana"]


class Line(Model, table="sm_line"):
    id: int = key()
    position: int


@dataclass
class LineMove:
    id: int
    position: int


@dataclass
class LineMoves:
    moves: list[LineMove]


@unit(path="/lines")
class Lines:
    @db("other")
    def put(self, position: int) -> Line:
        return add(Line(position=position))

    @db("other")
    def rows(self) -> list[Line]:
        return find(Line, order=Line.id, limit=50)

    @db("other")
    def move(self, moves: list[LineMove]) -> None:
        set_many(Line, moves)

    @command(path="/make/{position}", public=True)
    async def make(self, position: int) -> int:
        return (await self.put(position)).id

    @command(path="/move", public=True)
    async def do_move(self, new: LineMoves) -> None:
        await self.move(new.moves)

    @query(path="/", public=True)
    async def every(self) -> list[int]:
        return [line.position for line in await self.rows()]


class _Create:
    def __init__(self):
        self.left = [("db.command/1", "other", ["create"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


async def test_a_second_database(serving, tmp_path):
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/first_test.db"\n'
        f'[db.other]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/other_test.db"\n'
    )
    # The tables of the second database are made by a command that names it.
    await _loop._command(App(Lines, config=config), _Create(), str(tmp_path), "dev")
    async with serving(App(Lines, config=config)) as (client, _):
        ids = [(await client.call("POST", f"/lines/make/{n}")).json for n in (1, 2)]
        body = {"moves": [{"id": ids[0], "position": 8}, {"id": ids[1], "position": 9}]}
        assert (await client.call("POST", "/lines/move", body)).status in (200, 204)
        assert (await client.call("GET", "/lines")).json == [8, 9]
