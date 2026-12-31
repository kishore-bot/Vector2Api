"""A sum or product of whole numbers that passes 2^63 is refused and nothing is
stored, the same on SQLite and PostgreSQL.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import os
import subprocess

import pytest

from conftest import TCP, own_database
from vector2 import App, _loop, command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, change, db, get, key  # noqa: E402

ADDRESS, LINES = own_database("v2_int_overflow_test")
BACKENDS = [
    "sqlite",
    pytest.param("postgres", marks=pytest.mark.skipif(not ADDRESS, reason="VECTOR2_TEST_DB is not set")),
]
MOST = 2**63 - 1


class Tally(Model, table="io_tally"):
    id: int = key()
    n: int


@unit(path="/tally")
class Tallies:
    @db
    def put(self, n: int) -> int:
        return add(Tally(n=n)).id

    @db
    def read(self, id: int) -> Tally:
        return get(Tally, id)

    @db
    def more(self, id: int, by: int) -> None:
        change(Tally, where=[Tally.id == id], n=Tally.n + by)

    @db
    def times(self, id: int, by: int) -> None:
        change(Tally, where=[Tally.id == id], n=Tally.n * by)

    @command(path="/make/{n}", allow="open")
    async def make(self, n: int) -> int:
        return await self.put(n)

    @command(path="/n/{id}", allow="open")
    async def value(self, id: int) -> int:
        return (await self.read(id)).n

    @command(path="/more/{id}/{by}", allow="open")
    async def added(self, id: int, by: int) -> None:
        made = await self.more(id, by)
        return made

    @command(path="/straight/{id}/{by}", allow="open")
    async def straight(self, id: int, by: int) -> None:
        return await self.more(id, by)

    @command(path="/times/{id}/{by}", allow="open")
    async def multiplied(self, id: int, by: int) -> None:
        await self.times(id, by)


class _Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


@pytest.mark.parametrize("backend", BACKENDS)
async def test_a_whole_number_past_the_end_is_refused(backend, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    if backend == "sqlite":
        module, lines = "sqlite", f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/int_overflow_test.db"'
    else:
        module, lines = "postgres", LINES
        for text in ("drop schema public cascade", "create schema public"):
            subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)
    config = f'{TCP}[modules]\nuse = ["db", "{module}"]\n[db]\n{lines}\n'
    app = App(Tallies, tokens={"ann": _caller()}, config=config)
    await _loop._command(app, _Migrate(), str(tmp_path), "dev")
    async with serving(app) as (client, _):
        async def post(path):
            return await client.call("POST", f"/tally/{path}", headers=client.bearer("ann"))

        made = await post(f"make/{MOST - 1}")
        assert made.status == 200, made.text
        row = made.json
        assert (await post(f"more/{row}/1")).status == 200
        for path in (f"more/{row}/1", f"straight/{row}/1", f"times/{row}/2", f"more/{row}/{-MOST}"):
            reply = await post(path)
            if path.endswith(str(-MOST)):
                # Back into the range: done.
                assert reply.status == 200, reply.text
                continue
            assert (reply.status, reply.json["error"]["code"]) == (422, "E_VALIDATION"), (path, reply.text)
            assert (await post(f"n/{row}")).json == MOST, path
        low = (await post(f"make/{-MOST}")).json
        assert (await post(f"more/{low}/-10")).status == 422
        assert (await post(f"n/{low}")).json == -MOST
        assert (await post(f"times/{low}/1")).status == 200


def _caller():
    from vector2 import Caller

    return Caller("t", "ann", ("open",))
