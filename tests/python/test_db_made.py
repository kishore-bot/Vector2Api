"""A `@db` answer that holds made objects and written-out lists of them. It runs on
SQLite: no server is needed."""

import dataclasses
import inspect
import sqlite3
from typing import Annotated

import pytest

from conftest import make_tables
from vector2 import App, Json, Wrapped, command, query, repo, unit
from vector2.db import Model, add, cached, count, db, find, get, key
from vector2.errors import StartupError


class MadeTask(Model, table="made_task"):
    id: int = key()
    priority: int
    done: bool


@dataclasses.dataclass
class Priorities:
    priority: int
    open: int


@dataclasses.dataclass
class Totals:
    open_count: int
    done_count: int
    priorities: list[int]


@dataclasses.dataclass
class Stats:
    total: int
    totals: Totals
    by_priority: list[Priorities]
    empty: list[Priorities]
    latest: list[MadeTask]


@dataclasses.dataclass
class Fewer:
    total: int
    by_priority: list[Priorities]


@dataclasses.dataclass
class Named:
    all_tasks: Annotated[int, Json("ALL")]
    by_priority: list[Priorities]


@dataclasses.dataclass
class Five:
    n: int


@dataclasses.dataclass
class Four:
    in_five: list[Five]


@dataclasses.dataclass
class Three:
    in_four: Four


@dataclasses.dataclass
class Two:
    in_three: list[Three]


@dataclasses.dataclass
class One:
    in_two: Two


@dataclasses.dataclass
class Root:
    in_one: One | None


@repo
class MadeTasks:
    @db
    def put(self, priority: int, done: bool) -> MadeTask:
        return add(MadeTask(priority=priority, done=done))

    @db
    def stats(self) -> Stats:
        still = MadeTask.done == False  # noqa: E712
        return Stats(
            total=count(MadeTask),
            totals=Totals(
                open_count=count(MadeTask, where=[still]),
                done_count=count(MadeTask, where=[MadeTask.done == True]),  # noqa: E712
                priorities=[1, 2],
            ),
            by_priority=[Priorities(priority=p, open=count(MadeTask, where=[still, MadeTask.priority == p])) for p in (1, 2)],
            empty=[],
            latest=find(MadeTask, order=MadeTask.id, limit=2),
        )

    @db
    def deep(self) -> Root:
        return Root(in_one=One(in_two=Two(in_three=[Three(in_four=Four(in_five=[Five(n=count(MadeTask))]))])))

    @db
    def named(self) -> Named:
        return Named(all_tasks=count(MadeTask), by_priority=[Priorities(1, count(MadeTask, where=[MadeTask.priority == 1]))])

    @db
    def of(self, id: int) -> list[Priorities]:
        task = get(MadeTask, id)
        return [Priorities(priority=task.priority, open=count(MadeTask))]


@unit(path="/")
class MadeRoutes:
    tasks: MadeTasks

    @db
    @query(path="/direct", public=True)
    def direct(self) -> Fewer:
        return Fewer(total=count(MadeTask), by_priority=[Priorities(priority=1, open=count(MadeTask))])

    @command(path="/put", public=True)
    async def put(self, priority: int, done: bool) -> MadeTask:
        return await self.tasks.put(priority, done)

    @query(path="/stats", public=True)
    async def stats(self) -> Stats:
        return await self.tasks.stats()

    @query(path="/python", public=True)
    async def python(self) -> str:
        made = await self.tasks.stats()
        assert type(made) is Stats and type(made.totals) is Totals
        assert [type(one) for one in made.by_priority] == [Priorities, Priorities] and made.empty == []
        assert type(made.latest[0]) is MadeTask
        return "real"

    @query(path="/fewer", public=True)
    async def fewer(self) -> Fewer:
        return await self.tasks.stats()

    @query(path="/wrapped", public=True, answer=Wrapped)
    async def wrapped(self) -> Stats:
        return await self.tasks.stats()

    @query(path="/deep", public=True)
    async def deep(self) -> Root:
        return await self.tasks.deep()

    @query(path="/named", public=True)
    async def named(self) -> Named:
        return await self.tasks.named()

    @query(path="/of/{id}", public=True)
    async def of(self, id: int) -> list[Priorities]:
        return await self.tasks.of(id)


@repo
class Kept:
    @cached(seconds=60)
    @db
    def stats(self) -> Fewer:
        return Fewer(total=count(MadeTask), by_priority=[Priorities(priority=1, open=count(MadeTask))])


@unit(path="/")
class KeptRoutes:
    kept: Kept
    tasks: MadeTasks

    @query(path="/kept", public=True)
    async def stats(self) -> Fewer:
        return await self.kept.stats()


def _config(folder) -> str:
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "openapi"]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/made_test.db"\n'
    )


async def _app(folder, *units, **options) -> App:
    await make_tables(App(*units, config=_config(folder), **options), folder)
    return App(*units, config=_config(folder), **options)


async def _three(client) -> None:
    for path in ("priority=1&done=false", "priority=2&done=false", "priority=2&done=true"):
        assert (await client.call("POST", f"/put?{path}")).status == 200


EXPECTED = {
    "total": 3,
    "totals": {"open_count": 2, "done_count": 1, "priorities": [1, 2]},
    "by_priority": [{"priority": 1, "open": 1}, {"priority": 2, "open": 1}],
    "empty": [],
    "latest": [{"id": 1, "priority": 1, "done": False}, {"id": 2, "priority": 2, "done": False}],
}


async def test_nested_objects_and_lists(tmp_path, serving, monkeypatch):
    app = await _app(tmp_path, MadeRoutes)
    async with serving(app) as (client, _):
        await _three(client)
        assert (await client.call("GET", "/python")).json == "real"
        assert (await client.call("GET", "/fewer")).json == {"total": 3, "by_priority": EXPECTED["by_priority"]}
        assert (await client.call("GET", "/wrapped")).json["data"] == EXPECTED
        assert (await client.call("GET", "/of/1")).json == [{"priority": 1, "open": 3}]
        assert (await client.call("GET", "/of/99")).status == 404
        document = (await client.call("GET", "/openapi.json")).json
        found = document["paths"]["/stats"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
        if "$ref" in found:
            found = document["components"]["schemas"][found["$ref"].rsplit("/", 1)[1]]
        assert set(found["properties"]["by_priority"]["items"]["properties"]) == {"priority", "open"}, found

        # From here no `@db` result may be made in Python: these routes are the engine's alone.
        async def never(*args, **kwargs):
            raise AssertionError("Python answered")

        monkeypatch.setattr("vector2.db.call.run", never)
        # The control: a route that does go through Python now fails.
        assert (await client.call("GET", "/python")).status == 500
        assert (await client.call("GET", "/stats")).json == EXPECTED
        assert (await client.call("GET", "/direct")).json == {"total": 3, "by_priority": [{"priority": 1, "open": 3}]}
        assert (await client.call("GET", "/deep")).json == {
            "in_one": {"in_two": {"in_three": [{"in_four": {"in_five": [{"n": 3}]}}]}}
        }


async def test_camel_and_json_names_reach_every_depth(tmp_path, serving):
    app = await _app(tmp_path, MadeRoutes, json_names="camel")
    async with serving(app) as (client, _):
        await _three(client)
        stats = (await client.call("GET", "/stats")).json
        named = (await client.call("GET", "/named")).json
    assert stats["totals"] == {"openCount": 2, "doneCount": 1, "priorities": [1, 2]}
    assert stats["byPriority"] == EXPECTED["by_priority"]
    assert named == {"ALL": 3, "byPriority": [{"priority": 1, "open": 1}]}


async def test_cached_keeps_the_nested_answer(tmp_path, serving):
    app = await _app(tmp_path, KeptRoutes, MadeRoutes)
    async with serving(app) as (client, _):
        await _three(client)
        first = (await client.call("GET", "/kept")).json
        # A write of another program is not seen by the cache: the second answer is the kept one.
        with sqlite3.connect(tmp_path / "made_test.db") as other:
            other.execute("insert into made_task (priority, done) values (1, 0)")
        second = (await client.call("GET", "/kept")).json
        await client.call("POST", "/put?priority=1&done=false")
        after = (await client.call("GET", "/kept")).json
    assert first == second == {"total": 3, "by_priority": [{"priority": 1, "open": 3}]}
    assert after["total"] == 5


# ---------------------------------------------------------------- refusals


@dataclasses.dataclass
class Box:
    one: Priorities


@dataclasses.dataclass
class Boxes:
    many: list[Priorities]


@dataclasses.dataclass
class Six:
    root: Root


def _line(function, text: str) -> str:
    """`file:line` of the first line of `function` that holds `text`."""
    lines, first = inspect.getsourcelines(function)
    number = next(first + at for at, line in enumerate(lines) if text in line)
    return f"test_db_made.py:{number} "


async def _refused(tmp_path, function, at: str, message: str) -> None:
    routes = unit(type("Refused", (), {"wrong": db(query(path="/wrong", public=True)(function))}))
    with pytest.raises(StartupError) as caught:
        await _app(tmp_path, routes)
    said = str(caught.value)
    assert _line(function, at) in said and message in said, said


async def test_a_wrong_type_names_the_line_and_the_field(tmp_path):
    def wrong(self) -> Boxes:
        return Boxes(many=[
            Priorities(priority=1, open=count(MadeTask)),
            Priorities(priority=2, open=find(MadeTask)),  # here
        ])

    await _refused(tmp_path, wrong, "# here", "many[1].open is declared int, but the answer gives rows of ")


async def test_a_list_where_one_object_is_declared(tmp_path):
    def wrong(self) -> Box:
        return Box(
            one=[Priorities(priority=1, open=count(MadeTask))],  # here
        )

    await _refused(tmp_path, wrong, "# here", "one is declared Priorities, but the answer gives a list")


async def test_another_class_than_the_declared_one(tmp_path):
    def wrong(self) -> Box:
        return Box(one=Five(n=1))  # here

    await _refused(tmp_path, wrong, "# here", "one is declared Priorities, but the answer gives Five")


async def test_numbers_where_objects_are_declared(tmp_path):
    def wrong(self) -> Boxes:
        return Boxes(many=[1, 2])  # here

    await _refused(tmp_path, wrong, "# here", "many is declared list[Priorities]")


async def test_a_list_of_objects_and_numbers(tmp_path):
    def wrong(self) -> Boxes:
        return Boxes(many=[Priorities(priority=1, open=1), 2])  # here

    await _refused(tmp_path, wrong, "# here", "many[1] is not a made object")


async def test_a_list_of_counts_is_refused_with_the_line(tmp_path):
    def wrong(self) -> Boxes:
        return Boxes(many=[count(MadeTask)])  # here

    await _refused(tmp_path, wrong, "# here", "a list of made objects, [X(...), X(...)]")


async def test_a_missing_field_names_the_line(tmp_path):
    def wrong(self) -> Box:
        return Box(one=Priorities(priority=1))  # here

    await _refused(tmp_path, wrong, "# here", "open")


async def test_an_unknown_field_names_the_line(tmp_path):
    def wrong(self) -> Box:
        return Box(one=Priorities(priority=1, open=1, shut=2))  # here

    await _refused(tmp_path, wrong, "# here", "shut")


async def test_more_than_five_objects_deep(tmp_path):
    def wrong(self) -> Six:
        return Six(root=Root(in_one=One(in_two=Two(in_three=[Three(in_four=Four(in_five=[Five(n=1)]))]))))  # here

    await _refused(tmp_path, wrong, "# here", "6 deep")


@pytest.mark.parametrize("loop", ["for p in range(3)", "for p in (1, 2) if p"])
async def test_other_comprehensions_stay_refused(tmp_path, loop):
    space = {"Priorities": Priorities, "Boxes": Boxes}
    source = f"def wrong(self) -> Boxes:\n    return Boxes(many=[Priorities(priority=p, open=1) {loop}])\n"
    path = tmp_path / "wrong_made.py"
    path.write_text(source, encoding="utf-8")
    exec(compile(source, str(path), "exec"), space)
    routes = unit(type("Refused", (), {"wrong": db(query(path="/wrong", public=True)(space["wrong"]))}))
    with pytest.raises(StartupError, match="comprehension"):
        await _app(tmp_path, routes)


def test_a_hundred_and_one_written_objects_are_refused():
    from vector2.db.answer import answer_of

    def wrong(self) -> list[Five]:
        return [Five(n=1)]

    with pytest.raises(StartupError, match="101 objects; the most is 100"):
        answer_of(wrong, [Five(n=1)] * 101, list[Five])
