"""PostgreSQL: `transaction_timeout` and `long_transaction` of the entry, and a
table that changes under the first statement of a transaction.

Needs VECTOR2_TEST_ONLY_DB, VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import asyncio
import logging
import os
import subprocess
from dataclasses import dataclass

import pytest

from conftest import TCP, own_database
from vector2 import App, Caller, _loop, command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB") or not os.environ.get("VECTOR2_TEST_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB and VECTOR2_TEST_DB are needed", allow_module_level=True)

from vector2.db import Model, add, change, db, find, get, key  # noqa: E402

ADDRESS, LINES = own_database("v2_pg_transactions_test")


class Line(Model, table="pt_line"):
    id: int = key()
    title: str


@dataclass
class Pair:
    one: Line
    two: Line


class Mark(Model, table="pt_mark"):
    id: int = key()
    line: int
    seen: int = 0


@dataclass
class Marked:
    title: str
    marks: int


@unit(path="/lines")
class Lines:
    @db
    def mark(self, id: int) -> int:
        return add(Mark(line=id)).id

    @db
    @command(path="/direct/{id}", allow="open")
    def behind(self, id: int) -> Marked:
        """The line is asked for when the answer about the mark is there: a later trip."""
        mark = get(Mark, id, lock=True)
        line = get(Line, mark.line, lock=True)
        change(Mark, where=[Mark.id == mark.id], seen=Mark.seen + 1)
        return Marked(title=line.title, marks=mark.seen)

    @db
    def put(self, title: str) -> int:
        return add(Line(title=title)).id

    @db
    def read(self, id: int) -> Line:
        return get(Line, id)

    @db
    def all(self) -> list[Line]:
        return find(Line, order=Line.id, limit=50)

    @db
    def rename(self, id: int, title: str) -> None:
        change(Line, where=[Line.id == id], title=title)

    @db
    def add_two(self, title: str) -> Pair:
        one = add(Line(title=title))
        two = add(Line(title=title))
        return Pair(one=one, two=two)

    @db
    def add_unread(self, title: str) -> str:
        line = add(Line(title=title))
        find(Line, order=Line.id, limit=50)
        return line.title

    @db
    def add_two_unread(self, title: str) -> str:
        line = add(Line(title=title))
        find(Line, order=Line.id, limit=50)
        find(Line, order=Line.id, limit=50)
        return line.title

    @db
    def two_unread(self) -> str:
        find(Line, order=Line.id, limit=50)
        find(Line, order=Line.id, limit=50)
        return "read"

    @command(path="/mark/{id}", allow="open")
    async def new_mark(self, id: int) -> int:
        return await self.mark(id)

    @command(path="/behind/{id}", allow="open")
    async def seen(self, id: int) -> list[str]:
        made = await self.behind(id)
        return [made.title, str(made.marks)]

    @command(path="/apart/{id}", allow="open")
    async def apart(self, id: int) -> str:
        await self.mark(id)
        return (await self.read(id)).title

    @command(path="/unread/{title}", allow="open")
    async def unread(self, title: str) -> list[str]:
        return [await self.add_unread(title), await self.add_two_unread(title), await self.two_unread()]

    @command(path="/alone", allow="open")
    async def alone(self) -> str:
        return await self.two_unread()

    @command(path="/both/{title}", allow="open")
    async def both(self, title: str) -> str:
        return (await self.add_two(title)).two.title

    @command(path="/slow/{millis}", allow="open")
    async def slow(self, millis: int) -> None:
        await self.put("first")
        await asyncio.sleep(millis / 1000)
        await self.put("second")

    @command(path="/last/{millis}", allow="open")
    async def last(self, millis: int) -> None:
        await self.put("only")
        await asyncio.sleep(millis / 1000)

    @command(path="/put/{title}", allow="open")
    async def make(self, title: str) -> int:
        return await self.put(title)

    @command(path="/rename/{id}/{title}", allow="open")
    async def renamed(self, id: int, title: str) -> str:
        before = await self.read(id)
        await self.rename(id, title)
        return before.title

    @command(path="/all", allow="open")
    async def every(self) -> list[str]:
        return [line.title for line in await self.all()]


class _Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


def sql(text: str) -> None:
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)


@pytest.fixture
def served(serving, tmp_path, monkeypatch):
    """`served(lines)`: the app on a new database, with more lines of `[db]`."""
    monkeypatch.chdir(tmp_path)

    def start(more: str):
        sql("drop schema public cascade")
        sql("create schema public")
        config = f'{TCP}[modules]\nuse = ["db", "postgres"]\n[db]\n{LINES}\n{more}\n'
        app = App(Lines, tokens={"ann": Caller("t", "ann", ("open",))}, config=config)

        class Start:
            async def __aenter__(self):
                await _loop._command(app, _Migrate(), str(tmp_path), "dev")
                self.serving = serving(app)
                client, _ = await self.serving.__aenter__()

                async def post(path: str):
                    return await client.call("POST", f"/lines/{path}", headers=client.bearer("ann"))

                return post

            async def __aexit__(self, *error):
                return await self.serving.__aexit__(*error)

        return Start()

    return start


async def test_a_transaction_past_its_timeout_is_not_committed(served):
    async with served('transaction_timeout = "0.4"') as post:
        for path in ("slow/700", "last/700"):
            reply = await post(path)
            assert reply.status == 503, (path, reply.text)
            assert (await post("all")).json == [], path
        assert (await post("slow/0")).status == 200
        assert (await post("all")).json == ["first", "second"]


async def test_a_long_transaction_is_logged(served, caplog):
    # Far apart: on a busy computer a short transaction can take half a second.
    with caplog.at_level(logging.WARNING):
        async with served('long_transaction = "1.5"') as post:
            assert (await post("slow/0")).status == 200
            assert not [r for r in caplog.records if "long_transaction" in r.getMessage()]
            assert (await post("slow/2000")).status == 200
            said = [r.getMessage() for r in caplog.records if "long_transaction" in r.getMessage()]
    assert len(said) == 1, said


async def test_a_changed_table_does_not_stop_the_first_statement(served):
    async with served('pool = 1') as post:
        row = (await post("put/one")).json
        assert (await post(f"rename/{row}/two")).json == "one"
        sql("alter table pt_line alter column title type varchar(200)")
        reply = await post(f"rename/{row}/three")
        assert (reply.status, reply.json) == (200, "two"), reply.text


async def test_a_changed_table_does_not_stop_statements_sent_together(served):
    async with served('pool = 1') as post:
        assert (await post("both/a")).json == "a"
        sql("alter table pt_line alter column title type varchar(200)")
        for title in ("b", "c"):
            reply = await post(f"both/{title}")
            assert (reply.status, reply.json) == (200, title), reply.text


async def test_a_changed_table_does_not_stop_a_later_statement(served):
    """The plan that no longer fits is the one of a later trip, so the fault has ended
    the transaction. What the engine holds whole runs again from its start; when code of
    the app runs in between it cannot, and the client is told to try again."""
    async with served('pool = 1') as post:
        row = (await post("put/one")).json
        mark = (await post(f"mark/{row}")).json
        assert (await post(f"behind/{mark}")).json == ["one", "0"]
        assert (await post(f"apart/{row}")).json == "one"
        sql("alter table pt_line alter column title type varchar(200)")
        reply = await post(f"direct/{mark}")
        assert (reply.status, reply.json) == (200, {"title": "one", "marks": 1}), reply.text
        assert (await post(f"behind/{mark}")).json == ["one", "2"], "the write of the lost try counted"
        sql("alter table pt_line alter column title type varchar(210)")
        assert (await post(f"apart/{row}")).status == 503
        assert (await post(f"apart/{row}")).status == 200


async def test_reads_whose_rows_are_not_used_are_sent_together(served):
    async with served("") as post:
        reply = await post("unread/a")
        assert (reply.status, reply.json) == (200, ["a", "a", "read"]), reply.text
        assert (await post("alone")).json == "read"
