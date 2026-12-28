"""`time`, `timedelta` and `set[T]` in the database: columns, filters, sums, pages
and JSON columns, with and without Python.

SQLite needs VECTOR2_TEST_ONLY_DB (the modules are built); PostgreSQL also needs
VECTOR2_TEST_DB (the address for `psql`) and VECTOR2_TEST_DB_CONFIG."""

import os
import re
import subprocess
from dataclasses import dataclass
from datetime import time, timedelta
from typing import Annotated

import pytest

from conftest import TCP
from vector2 import App, _loop, command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Max, Min, Model, Page, Sum, add, change, db, find, get, group, key, page, save  # noqa: E402

SHARED = os.environ.get("VECTOR2_TEST_DB_CONFIG")
ADDRESS = os.environ.get("VECTOR2_TEST_DB")
BACKENDS = ["sqlite", *(["postgres"] if SHARED and ADDRESS else [])]
OWN = "v2_types_test"
# A plan reads a constant of its module, as it does for a date.
NINE = time(9, 0)
MEETINGS = (NINE, time(17, 30))


class Slot(Model, table="types_slot"):
    id: int = key()
    day: str
    at: time
    spent: timedelta
    late: time | None = None
    seats: int = 0
    tags: set[str] = None
    waits: list[timedelta] = None


@dataclass
class New:
    day: str
    at: time
    spent: timedelta
    tags: set[str]
    waits: list[timedelta]
    late: time | None = None


@dataclass
class Total:
    day: str
    spent: Annotated[timedelta, Sum(Slot.spent)]
    first: Annotated[time, Min(Slot.at)]
    last: Annotated[time, Max(Slot.at)]
    longest: Annotated[timedelta, Max(Slot.spent)]


@unit(path="/s")
class Slots:
    @db
    def put(self, day: str, at: time, spent: timedelta, late: time | None, tags: set[str],
            waits: list[timedelta]) -> int:
        return add(Slot(day=day, at=at, spent=spent, late=late, tags=tags, waits=waits)).id

    @db
    def one(self, id: int) -> Slot:
        return get(Slot, id)

    @db
    def later(self, at: time) -> list[Slot]:
        return find(Slot, where=Slot.at > at, order=Slot.at)

    @db
    def longer(self, than: timedelta) -> list[Slot]:
        return find(Slot, where=Slot.spent >= than, order=Slot.spent.desc())

    @db
    def either(self) -> list[Slot]:
        return find(Slot, where=Slot.at.in_(MEETINGS), order=Slot.id)

    @db
    def totals(self) -> list[Total]:
        return group(Total)

    @db
    def pages(self, cursor: str | None) -> Page[Slot]:
        return page(Slot, order=Slot.spent, size=1, cursor=cursor)

    @db
    def more(self, id: int, by: timedelta) -> None:
        change(Slot, where=[Slot.id == id], spent=Slot.spent + by)

    @db
    def move(self, id: int, at: time) -> None:
        save(Slot, id, at=at)

    @db
    def same(self, id: int) -> int:
        found = get(Slot, id)
        return add(Slot(day=found.day, at=found.at, spent=found.spent, tags=found.tags, waits=found.waits)).id

    @db
    def length(self, id: int) -> timedelta:
        return get(Slot, id).spent

    @db
    def among(self, ids: set[int]) -> list[Slot]:
        return find(Slot, where=Slot.id.in_(ids), order=Slot.id)

    # A whole number where a duration stands would be microseconds.
    @db
    def add_number(self, id: int, number: int) -> None:
        change(Slot, where=[Slot.id == id], spent=Slot.spent + number)

    @db
    def over_number(self, number: int) -> list[Slot]:
        return find(Slot, where=Slot.spent > number)

    @db
    def put_number(self, number: int, tags: set[str], waits: list[timedelta]) -> int:
        return add(Slot(day="x", at=NINE, spent=number, tags=tags, waits=waits)).id

    @db
    def number_of(self, spent: timedelta) -> list[Slot]:
        return find(Slot, where=Slot.id == spent)

    @query(public=True, path="/among/{first}/{second}")
    async def picked(self, first: int, second: int) -> list[Slot]:
        return await self.among({first, second})

    @command(public=True, path="/number/{way}/{id}")
    async def number(self, way: str, id: int) -> None:
        if way == "math":
            await self.add_number(id, 5)
        elif way == "where":
            await self.over_number(5)
        elif way == "put":
            await self.put_number(5, set(), [])
        else:
            await self.number_of(timedelta(seconds=1))

    # Without Python.
    @db
    @command(public=True, path="/straight")
    def straight(self, new: New) -> int:
        return add(Slot(day=new.day, at=new.at, spent=new.spent, late=new.late, tags=new.tags, waits=new.waits)).id

    @db
    @query(public=True, path="/straight/{id}")
    def straight_one(self, id: int) -> Slot:
        return get(Slot, id)

    @db
    @query(public=True, path="/longer/{than}")
    def straight_longer(self, than: timedelta) -> list[Slot]:
        return find(Slot, where=Slot.spent >= than, order=Slot.spent)

    @db
    @query(public=True, path="/length/{id}")
    def straight_length(self, id: int) -> timedelta:
        return get(Slot, id).spent

    # Through Python.
    @command(public=True, path="/through")
    async def through(self, new: New) -> int:
        return await self.put(new.day, new.at, new.spent, new.late, new.tags, new.waits)

    @command(public=True, path="/more/{id}/{by}")
    async def added(self, id: int, by: timedelta) -> None:
        await self.more(id, by)

    @command(public=True, path="/move/{id}/{at}")
    async def moved(self, id: int, at: time) -> None:
        await self.move(id, at)

    @command(public=True, path="/same/{id}")
    async def copied(self, id: int) -> int:
        return await self.same(id)

    @query(public=True, path="/one/{id}")
    async def read(self, id: int) -> Slot:
        row = await self.one(id)
        assert type(row.at) is time and type(row.spent) is timedelta and type(row.tags) is set
        assert all(type(one) is timedelta for one in row.waits)
        return row

    @query(public=True, path="/measured/{id}")
    async def measured(self, id: int) -> timedelta:
        found = await self.length(id)
        assert type(found) is timedelta
        return found

    @query(public=True, path="/later/{at}")
    async def after(self, at: time) -> list[Slot]:
        return await self.later(at)

    @query(public=True, path="/most/{than}")
    async def most(self, than: timedelta) -> list[Slot]:
        return await self.longer(than)

    @query(public=True, path="/either")
    async def one_of(self) -> list[Slot]:
        return await self.either()

    @query(public=True, path="/totals")
    async def sums(self) -> list[Total]:
        return await self.totals()

    @query(public=True, path="/pages")
    async def paged(self, cursor: str | None = None) -> Page[Slot]:
        return await self.pages(cursor)


class _Job:
    """One command of `vector2 db`, as the engine gives it to `_command`."""

    def __init__(self, *words):
        self.left = [("db.command/1", "", list(words))]
        self.code, self.text = None, ""

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        self.code, self.text = code, text


async def command_of(backend, folder, *words):
    job = _Job(*words)
    await _loop._command(App(Slots, config=config(backend, folder)), job, str(folder), "dev")
    return job


def psql(statement):
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", statement], check=True, capture_output=True)


@pytest.fixture(params=BACKENDS)
def backend(request):
    if request.param == "postgres":
        psql(f"DROP DATABASE IF EXISTS {OWN} WITH (FORCE)")
        psql(f"CREATE DATABASE {OWN}")
    yield request.param
    if request.param == "postgres":
        psql(f"DROP DATABASE {OWN} WITH (FORCE)")


def config(backend, folder):
    if backend == "sqlite":
        lines, modules = f'kind = "sqlite"\nname = "{folder.as_posix()}/types_test.db"', '"db", "sqlite"'
    else:
        lines, modules = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', SHARED), '"db", "postgres"'
    return f"{TCP}[modules]\nuse = [{modules}]\n[db]\n{lines}\n"


ONE = {"day": "mon", "at": "09:00", "spent": "PT1H30M", "tags": ["b", "a"], "waits": ["PT1S", "-PT1S"]}
TWO = {"day": "mon", "at": "17:30:00.5", "spent": "P1D", "tags": [], "waits": [], "late": "23:00"}


async def test_types_in_the_database(serving, tmp_path, backend):
    made = App(Slots, config=config(backend, tmp_path))
    first = await command_of(backend, tmp_path, "migrate")
    assert first.code == 0, first.text
    # A second time: the tables are as the models want them.
    again = await command_of(backend, tmp_path, "migrate", "--plan")
    assert again.code == 0 and "types_slot" not in again.text, again.text
    async with serving(made) as (client, _):

        async def ok(method, path, body=None):
            reply = await client.call(method, path, body)
            assert reply.status == 200, reply.text
            return reply.json

        first = await ok("POST", "/s/straight", ONE)
        second = await ok("POST", "/s/through", TWO)
        one = {"id": first, "day": "mon", "at": "09:00:00", "spent": "PT1H30M", "late": None, "seats": 0, "tags": ["a", "b"],
               "waits": ["PT1S", "-PT1S"]}
        two = {"id": second, "day": "mon", "at": "17:30:00.500000", "spent": "P1D", "late": "23:00:00", "seats": 0, "tags": [],
               "waits": []}
        assert await ok("GET", f"/s/straight/{first}") == one
        assert await ok("GET", f"/s/one/{first}") == one
        assert await ok("GET", f"/s/one/{second}") == two
        assert await ok("GET", f"/s/length/{first}") == "PT1H30M"
        assert await ok("GET", f"/s/measured/{first}") == "PT1H30M"
        assert await ok("GET", "/s/later/09:00") == [two]
        assert await ok("GET", "/s/later/08:59:59.999999") == [one, two]
        assert await ok("GET", "/s/most/PT1H30M") == [two, one]
        assert await ok("GET", "/s/longer/PT2H") == [two]
        assert await ok("GET", "/s/either") == [one]
        assert await ok("GET", "/s/totals") == [
            {"day": "mon", "spent": "P1DT1H30M", "first": "09:00:00", "last": "17:30:00.500000", "longest": "P1D"}]
        start = await ok("GET", "/s/pages")
        assert start["items"] == [one]
        assert (await ok("GET", f"/s/pages?cursor={start['next']}"))["items"] == [two]
        await ok("POST", f"/s/more/{first}/PT30M")
        await ok("POST", f"/s/move/{first}/10:15")
        copy = await ok("POST", f"/s/same/{first}")
        assert [row["id"] for row in await ok("GET", f"/s/among/{second}/{first}")] == [first, second]
        for way in ("math", "where", "put", "into"):
            reply = await client.call("POST", f"/s/number/{way}/{first}")
            assert reply.status >= 400, (way, reply.text)
        assert await ok("GET", f"/s/length/{first}") == "PT2H"
        found = await ok("GET", f"/s/one/{copy}")
        assert (found["spent"], found["at"], found["tags"]) == ("PT2H", "10:15:00", ["a", "b"])


OLD = """
from datetime import time, timedelta

from vector2 import App, unit
from vector2.db import Model, db, find, key


class Grow(Model, table="types_grow"):
    id: int = key()
{fields}

@unit
class Rows:
    @db
    def all(self) -> list[Grow]:
        return find(Grow)


def make(config):
    return App(Rows, config=config)
"""

NEW_FIELDS = """    at: time = time(9, 30)
    late: time = time(23, 59, 59, 5)
    spent: timedelta = timedelta(hours=1)
    short: timedelta = timedelta(microseconds=-5)
    tags: set[str] | None = None
"""


async def test_a_new_column_of_an_old_table(tmp_path, monkeypatch, backend):
    monkeypatch.syspath_prepend(str(tmp_path))
    for name, fields in [("grow_old", "    note: str = 'a'\n"), ("grow_new", "    note: str = 'a'\n" + NEW_FIELDS)]:
        (tmp_path / f"{name}.py").write_text(OLD.replace("{fields}", fields), encoding="utf-8")

    async def run(name, *words):
        job = _Job(*words)
        app = __import__(name).make(config(backend, tmp_path))
        await _loop._command(app, job, str(tmp_path), "dev")
        assert job.code == 0, job.text
        return job.text

    await run("grow_old", "migrate")
    await run("grow_new", "migrate")
    again = await run("grow_new", "migrate", "--plan")
    assert "types_grow" not in again, again


MIXED = """
from datetime import timedelta

from vector2 import App, unit
from vector2.db import Model, change, db, key


class Mix(Model, table="types_mix"):
    id: int = key()
    seats: int = 0
    spent: timedelta = timedelta(0)


@unit
class Rows:
    @db
    def mix(self, by: timedelta) -> None:
        change(Mix, where=[], {change})


def make(config):
    return App(Rows, config=config)
"""


@pytest.mark.parametrize("line", ["spent=Mix.seats", "spent=Mix.seats + by", "seats=Mix.spent"])
async def test_a_column_of_another_kind_is_refused_at_start(tmp_path, monkeypatch, line):
    monkeypatch.syspath_prepend(str(tmp_path))
    name = "mix_" + re.sub(r"\W", "_", line)
    (tmp_path / f"{name}.py").write_text(MIXED.replace("{change}", line), encoding="utf-8")
    app = __import__(name).make(config("sqlite", tmp_path))
    with pytest.raises(Exception) as error:
        async with app.serve(port=0):
            pass
    assert type(error.value).__name__ == "StartupError", error.value
