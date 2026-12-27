"""The type a route promises is all that leaves: a table row or another class
gives only the promised fields. `owner_note` is the secret of these tests.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import json
import os
import sqlite3
from collections.abc import AsyncIterator
from dataclasses import dataclass, field

import pytest

from conftest import make_tables
from vector2 import App, Caller, command, query, repo, stream, unit
from vector2.errors import StartupError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key  # noqa: E402

SECRET = "never-leaves"


class DtoTask(Model):
    id: int = key()
    title: str
    owner_note: str


@dataclass
class TaskOut:
    id: int
    title: str


@dataclass
class Row:
    id: int
    title: str
    owner_note: str = SECRET


@dataclass
class Board[T]:
    name: str
    items: list[T]
    first: T | None = None


@dataclass
class Tree:
    title: str
    below: list["Tree"] = field(default_factory=list)


@dataclass
class Title:
    title: str


@dataclass
class Leaf(Title):
    owner_note: str = SECRET


@dataclass
class Branch(Leaf):
    below: list[Leaf] = field(default_factory=list)


@dataclass
class Page[T]:
    items: list[T]


@dataclass
class Holder[T]:
    page: Page[T]


@dataclass
class Two:
    tasks: Holder[TaskOut]
    titles: Holder[Title]


@dataclass
class Rows(Page[TaskOut]):
    pass


@dataclass
class Short:
    id: int


@dataclass
class Wrong:
    id: int
    title: int


@unit(path="/tasks")
class Tasks:
    @db
    def put(self, title: str) -> DtoTask:
        return add(DtoTask(title=title, owner_note=SECRET))

    @db
    def every(self) -> list[DtoTask]:
        return find(DtoTask, order=DtoTask.id, limit=100)

    @command(path="/", public=True)
    async def add(self, title: str) -> TaskOut:
        return await self.put(title)

    @query(path="/", public=True)
    async def all(self) -> list[TaskOut]:
        return await self.every()

    @query(public=True)
    async def board(self) -> Board[TaskOut]:
        return Board("mine", [Row(1, "a")], Row(2, "b"))

    @query(public=True)
    async def tree(self) -> Tree:
        return Branch("top", below=[Branch("low", below=[Branch("leaf")])])

    @query(public=True)
    async def maybe(self, there: bool) -> TaskOut | None:
        return Row(3, "c") if there else None

    @query(public=True)
    async def subclass(self) -> Title:
        return Leaf("sub")

    @query(public=True)
    async def either(self, text: bool) -> TaskOut | str:
        return "just text" if text else Row(7, "f")

    @query(public=True)
    async def hidden(self) -> TaskOut | str:
        return {"owner_note": SECRET}

    @query(public=True)
    async def two(self) -> Two:
        return Two(Holder(Page([Row(1, "a")])), Holder(Page([Leaf("leaf")])))

    @query(public=True)
    async def rows(self) -> Rows:
        return Rows([Row(8, "g")])

    @query(public=True)
    async def pair(self) -> tuple[TaskOut, int]:
        return Row(4, "d"), 5

    @query(public=True)
    async def missing(self) -> TaskOut:
        return Short(1)

    @query(public=True)
    async def mistyped(self) -> TaskOut:
        return Wrong(1, 2)

    @query(public=True)
    async def dictionary(self) -> TaskOut:
        return {"id": 1, "title": "x", "owner_note": SECRET}

    @query(public=True)
    async def nothing(self) -> None:
        return Row(9, "h")

    @query(public=True)
    async def names(self) -> list[str]:
        return ["a", Row(10, "i")]

    @query(public=True)
    async def inside(self) -> TaskOut:
        return TaskOut(1, Row(11, "j"))

    @query(public=True)
    async def number(self) -> int | None:
        return {"owner_note": SECRET}

    @stream(public=True)
    async def live(self) -> AsyncIterator[TaskOut]:
        yield Row(6, "e")


@unit
class Writes:
    @db
    def put(self, title: str) -> DtoTask:
        return add(DtoTask(title=title, owner_note=SECRET))

    @command(path="/", once=True, allow="w")
    async def write(self, title: str) -> TaskOut:
        return await self.put(title)


@unit
class Direct:
    @db
    @command(path="/", public=True)
    def add(self, title: str) -> DtoTask:
        return add(DtoTask(title=title, owner_note=SECRET))

    @db
    @query(public=True)
    def cut(self) -> list[TaskOut]:
        return find(DtoTask, into=TaskOut, order=DtoTask.id, limit=10)


def _config(folder) -> str:
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/dto_test.db"\n'
    )


async def _app(folder, *units, **options) -> App:
    await make_tables(App(*units, config=_config(folder), **options), folder)
    return App(*units, config=_config(folder), **options)


async def test_a_table_row_gives_only_the_promised_fields(tmp_path, serving):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        made = await client.call("POST", "/tasks?title=a")
        listed = await client.call("GET", "/tasks")
    assert made.json == {"id": made.json["id"], "title": "a"}
    assert listed.json == [made.json]


async def test_a_route_without_python_reads_only_the_promised_columns_with_into(tmp_path, serving):
    app = await _app(tmp_path, Direct)
    async with serving(app) as (client, _):
        await client.call("POST", "/direct?title=a")
        cut = await client.call("GET", "/direct/cut")
    assert cut.json == [{"id": 1, "title": "a"}]


async def test_a_db_route_that_promises_less_than_its_query_gives_stops_the_start(tmp_path):
    @unit
    class Less:
        @db
        @query(public=True)
        def all(self) -> list[TaskOut]:
            return find(DtoTask, order=DtoTask.id, limit=10)

    with pytest.raises(StartupError, match="its answer is"):
        await _app(tmp_path, Less)


async def test_nested_classes_lists_unions_tuples_and_streams(tmp_path, serving):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        answers = {
            path: await client.call("GET", f"/tasks/{path}")
            for path in ("board", "tree", "maybe?there=true", "maybe?there=false", "subclass", "pair", "live",
                         "either?text=true", "either?text=false", "two", "rows")
        }
    assert not [path for path, reply in answers.items() if SECRET in reply.text]
    assert answers["board"].json == {"name": "mine", "items": [{"id": 1, "title": "a"}], "first": {"id": 2, "title": "b"}}
    assert answers["tree"].json == {
        "title": "top", "below": [{"title": "low", "below": [{"title": "leaf", "below": []}]}]
    }
    assert (answers["maybe?there=true"].json, answers["maybe?there=false"].json) == ({"id": 3, "title": "c"}, None)
    assert answers["pair"].json == [{"id": 4, "title": "d"}, 5]
    assert json.loads(answers["live"].text) == {"id": 6, "title": "e"}
    assert answers["subclass"].json == {"title": "sub"}
    assert (answers["either?text=true"].json, answers["either?text=false"].json) == ("just text", {"id": 7, "title": "f"})
    assert answers["two"].json == {"tasks": {"page": {"items": [{"id": 1, "title": "a"}]}},
                                   "titles": {"page": {"items": [{"title": "leaf"}]}}}
    assert answers["rows"].json == {"items": [{"id": 8, "title": "g"}]}


async def test_a_missing_or_wrongly_typed_field_is_a_500_named_in_the_log(tmp_path, serving, caplog):
    app = await _app(tmp_path, Tasks)
    async with serving(app) as (client, _):
        for path in ("missing", "mistyped", "dictionary", "hidden", "nothing", "names", "inside", "number"):
            reply = await client.call("GET", f"/tasks/{path}")
            assert reply.status == 500, (path, reply.text)
            assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text
            assert SECRET not in reply.text
    log = "\n".join(f"{record.message} {record.exc_info and record.exc_info[1]}" for record in caplog.records)
    assert "Tasks.missing" in log and "TaskOut.title" in log
    assert "Tasks.mistyped" in log and "another type for TaskOut.title" in log


async def test_the_stored_answer_of_once_has_no_secret(tmp_path, serving):
    app = await _app(tmp_path, Writes, tokens={"one": Caller("acme", "u1", ("w",))})
    sent = {"authorization": "Bearer one", "idempotency-key": "k1"}
    async with serving(app) as (client, _):
        first = await client.call("POST", "/writes?title=a", headers=sent)
        again = await client.call("POST", "/writes?title=a", headers=sent)
    assert first.body == again.body and first.json == {"id": first.json["id"], "title": "a"}
    with sqlite3.connect(tmp_path / "dto_test.db") as database:
        stored = [
            row
            for (table,) in database.execute("select name from sqlite_master where type = 'table'")
            if "idempotency" in table
            for row in database.execute(f'select * from "{table}"')
        ]
    assert stored and SECRET not in str(stored)


async def test_a_forwarded_row_that_lacks_a_promised_field_stops_the_start(tmp_path, serving):
    @dataclass
    class Owned:
        id: int
        owner: str

    @repo
    class Stored:
        @db
        def every(self) -> list[DtoTask]:
            return find(DtoTask, order=DtoTask.id, limit=1)

    @unit
    class Broken:
        stored: Stored

        @query(public=True)
        async def all(self) -> list[Owned]:
            return await self.stored.every()

    app = await _app(tmp_path, Broken, provide=[Stored])
    with pytest.raises(StartupError, match="Owned.owner"):
        async with serving(app):
            pass
