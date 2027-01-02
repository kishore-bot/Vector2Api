"""`datetime.time`, `timedelta` and `set[T]` in every input and every answer. The
database is in `test_types_db.py`."""

import asyncio
import datetime
import enum
import os
import uuid
from dataclasses import dataclass, field
from datetime import time, timedelta
from typing import Annotated

import pytest

from conftest import TCP, file_app
from vector2 import (
    App, Cookie, CookieSession, Form, Header, MaxLen, Query, Range, StartupError, command, query, service, unit,
)


class Color(enum.Enum):
    RED = "red"
    BLUE = "blue"


@dataclass
class Shift:
    start: time
    length: timedelta
    tags: set[str] = field(default_factory=set)
    colors: frozenset[Color] = frozenset()
    days: Annotated[set[datetime.date], MaxLen(3)] = field(default_factory=set)
    pause: Annotated[timedelta, Range(min=timedelta(0), max=timedelta(hours=2))] | None = None


@dataclass
class Seen:
    kinds: list[str]
    start: time
    length: timedelta
    ids: set[int]


@dataclass
class Picked:
    at: time = time(8, 0)
    spent: set[timedelta] = field(default_factory=set)


@dataclass
class Kept:
    when: time | None
    how_long: timedelta | None
    numbers: set[int]


def kinds(*values) -> list[str]:
    return [type(one).__name__ for one in values]


@unit(path="/t")
class Times:
    @command(public=True, path="/shift")
    async def shift(self, new: Shift) -> Shift:
        assert type(new.start) is time and type(new.length) is timedelta
        assert type(new.tags) is set and type(new.colors) is frozenset
        return new

    @query(public=True, path="/given/{start}/{length}")
    async def given(self, start: time, length: timedelta, ids: Annotated[set[int], Query()],
                    agent: Annotated[time | None, Header("X-At")] = None,
                    wait: Annotated[timedelta | None, Cookie("wait")] = None) -> Seen:
        return Seen(kinds(start, length, ids, agent, wait), start, length, ids)

    @query(public=True, path="/picked")
    async def picked(self, by: Annotated[Picked, Query()]) -> Picked:
        return by

    @query(public=True, path="/sets")
    async def sets(self, ids: Annotated[set[uuid.UUID], Query()],
                   words: Annotated[frozenset[str], Query()] = frozenset()) -> set[str]:
        return {str(one) for one in ids} | words

    @query(public=True, path="/made")
    async def made(self) -> Shift:
        return Shift(time(23, 59, 59, 5), timedelta(days=-1, seconds=1), {"b", "a", "c"}, frozenset(Color),
                     {datetime.date(2027, 1, 2), datetime.date(2026, 1, 2)})

    @query(public=True, path="/zoned")
    async def zoned(self) -> time:
        return time(1, 2, tzinfo=datetime.UTC)

    @command(public=True, path="/keep")
    async def keep(self, new: Kept, cart: CookieSession[Kept]) -> Kept:
        was = cart.data
        cart.save(new)
        return was or Kept(None, None, set())


KEY = "0123456789abcdef0123456789abcdef"


def app() -> App:
    return App(Times, config=f'{TCP}[session]\nkey = "{KEY}"\n[modules]\nuse = ["openapi"]\n')


def fields(reply):
    return [(one["in"], one["field"], one["rule"]) for one in reply.json["error"]["fields"]]


async def test_a_body_and_its_answer(serving):
    async with serving(app()) as (client, _):
        sent = {"start": "14:30", "length": "PT5400S", "tags": ["b", "a"], "colors": ["red", "blue"],
                "days": ["2027-01-01", "2026-01-01"], "pause": "PT0.5S"}
        reply = await client.call("POST", "/t/shift", sent)
        assert reply.status == 200, reply.text
        assert reply.json == {
            "start": "14:30:00", "length": "PT1H30M", "tags": ["a", "b"], "colors": ["blue", "red"],
            "days": ["2026-01-01", "2027-01-01"], "pause": "PT0.5S"}
        least = await client.call("POST", "/t/shift", {"start": "00:00:00.000001", "length": "-P2DT3S"})
        assert least.json["start"] == "00:00:00.000001" and least.json["length"] == "-P2DT3S", least.text
        assert least.json["tags"] == [] and least.json["colors"] == [] and least.json["pause"] is None


@pytest.mark.parametrize(("name", "value", "rule"), [
    ("start", "25:00", "time"), ("start", "14:30Z", "time"), ("start", "14:30+01:00", "time"), ("start", 5, "time"),
    ("length", "P1M", "duration"), ("length", "P1Y", "duration"), ("length", "1h", "duration"),
    ("length", "P106751992D", "duration"), ("length", "PT99999999999999999999999S", "duration"),
    ("pause", "-PT1S", "min"), ("pause", "PT3H", "max"),
])
async def test_what_a_body_may_not_hold(serving, name, value, rule):
    async with serving(app()) as (client, _):
        sent = {"start": "01:00", "length": "PT1S", name: value}
        reply = await client.call("POST", "/t/shift", sent)
        assert reply.status == 422, reply.text
        assert fields(reply) == [("body", name, rule)], reply.text


async def test_a_value_twice_in_a_set(serving):
    async with serving(app()) as (client, _):
        sent = {"start": "01:00", "length": "PT1S", "tags": ["a", "b", "a"],
                "days": ["2026-01-01", "2026-01-01", "2026-01-02", "2026-01-03"]}
        reply = await client.call("POST", "/t/shift", sent)
        assert reply.status == 422, reply.text
        assert fields(reply) == [("body", "tags[2]", "duplicate"), ("body", "days[1]", "duplicate"),
                                 ("body", "days", "max_items")], reply.text
        reply = await client.call("GET", "/t/given/01:00/PT1S?ids=1&ids=2&ids=1")
        assert reply.status == 422 and fields(reply) == [("query", "ids[2]", "duplicate")], reply.text
        one = "ab000000-0000-4000-8000-000000000000"
        reply = await client.call("GET", f"/t/sets?ids={one}&ids={one.upper()}")
        assert fields(reply) == [("query", "ids[1]", "duplicate")], reply.text


async def test_path_query_header_and_cookie(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/t/given/14:30/P1D?ids=3&ids=1", None, {"x-at": "07:05", "cookie": "wait=PT1M"})
        assert reply.status == 200, reply.text
        assert reply.json == {"kinds": ["time", "timedelta", "set", "time", "timedelta"], "start": "14:30:00",
                              "length": "P1D", "ids": [1, 3]}
        reply = await client.call("GET", "/t/given/nope/P1M?ids=x")
        assert reply.status == 422, reply.text
        assert [one[:2] for one in fields(reply)] == [("path", "start"), ("path", "length"), ("query", "ids[0]")]
        picked = await client.call("GET", "/t/picked?at=09:15&spent=PT2H&spent=PT1H")
        assert picked.json == {"at": "09:15:00", "spent": ["PT1H", "PT2H"]}, picked.text
        assert (await client.call("GET", "/t/picked")).json == {"at": "08:00:00", "spent": []}


async def test_what_an_answer_writes(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/t/made")
        assert reply.json == {
            "start": "23:59:59.000005", "length": "-PT23H59M59S", "tags": ["a", "b", "c"], "colors": ["blue", "red"],
            "days": ["2026-01-02", "2027-01-02"], "pause": None}, reply.text
        assert (await client.call("GET", "/t/zoned")).status == 500


async def test_a_cookie_session(serving):
    async with serving(app()) as (client, _):
        sent = {"when": "10:00", "how_long": "PT90M", "numbers": [2, 1]}
        first = await client.call("POST", "/t/keep", sent)
        assert first.status == 200, first.text
        cookie = first.headers["set-cookie"].split(";")[0]
        again = await client.call("POST", "/t/keep", sent, {"cookie": cookie, "origin": f"https://127.0.0.1:{client.port}"})
        assert again.json == {"when": "10:00:00", "how_long": "PT1H30M", "numbers": [1, 2]}, again.text


async def test_the_api_description(serving):
    async with serving(app()) as (client, _):
        found = (await client.call("GET", "/openapi.json")).json
        shift = found["components"]["schemas"] if "schemas" in found.get("components", {}) else {}
        text = str(found)
        assert "time-local" in text and "iso8601-duration" in text and "'uniqueItems': True" in text, shift
        assert "'format': 'time'" not in text and "'format': 'duration'" not in text


@dataclass
class Part:
    x: int


@pytest.mark.parametrize(("hint", "default", "said"), [
    (set[Part], ..., "a set holds single values"),
    (set[int | None], ..., "a set holds single values"),
    (set[list[int]], ..., "a set holds single values"),
    (time, time(1, tzinfo=datetime.UTC), "default"),
    (Annotated[timedelta, Range(min=1)], ..., "timedelta values"),
])
async def test_what_is_refused_at_start(hint, default, said):
    async def get(self, value: hint) -> str:
        return ""

    if default is not ...:
        get.__defaults__ = (default,)

    @unit
    class Bad:
        pass

    Bad.get = command(public=True)(get)
    with pytest.raises(StartupError, match=said):
        async with App(Bad, config=TCP).serve(port=0):
            pass


@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_GRAPHQL"), reason="VECTOR2_TEST_GRAPHQL is not set")
async def test_graphql_says_the_types(serving):
    config = f'{TCP}[session]\nkey = "{KEY}"\n[modules]\nuse = ["graphql"]\n[graphql]\nintrospection = true\n'
    async with serving(App(Times, config=config)) as (client, _):
        asked = {"query": '{timesGiven(start: "14:30", length: "PT90M", ids: [2, 1]) {start length ids}}'}
        reply = await client.call("POST", "/graphql", asked)
        assert reply.json == {"data": {"timesGiven": {"start": "14:30:00", "length": "PT1H30M", "ids": [1, 2]}}}, reply.text
        types = await client.call("POST", "/graphql", {"query": "{__schema {types {name}}}"})
        assert {"Time", "Duration"} <= {one["name"] for one in types.json["data"]["__schema"]["types"]}, types.text


@dataclass
class Sent:
    at: time
    tags: set[str]
    spent: frozenset[timedelta] = frozenset()


@unit(path="/f")
class Forms:
    @command(public=True)
    async def send(self, new: Annotated[Sent, Form()]) -> Sent:
        assert type(new.tags) is set and type(new.spent) is frozenset
        return new


async def test_a_form(serving):
    head = {"content-type": "application/x-www-form-urlencoded"}
    async with serving(App(Forms, config=TCP)) as (client, _):

        async def send(body):
            return await client.call("POST", "/f/send", body, head)

        reply = await send("at=10:00&tags=b&tags=a&spent=PT2H&spent=PT1M")
        assert reply.json == {"at": "10:00:00", "tags": ["a", "b"], "spent": ["PT1M", "PT2H"]}, reply.text
        assert (await send("at=10:00&tags=a&spent=PT1M&spent=PT60S")).status == 422
        assert fields(await send("at=10:00&tags=a&tags=a")) == [("form", "tags[1]", "duplicate")]


@dataclass
class Line:
    at: time
    spent: timedelta


@unit(path="/c")
class Sheets:
    @query(public=True, path="/round")
    async def round(self) -> list[Line]:
        from vector2.csv import read_csv, write_csv
        written = write_csv([Line(time(8, 5), timedelta(days=1, seconds=1))], Line)
        assert written.splitlines()[1] == b"08:05:00,P1DT1S", written
        read = read_csv(written + b"25:00,P1M\r\n", Line)
        assert [one.field for one in read.errors] == ["at", "spent"], read.errors
        assert type(read.good[0].at) is time and type(read.good[0].spent) is timedelta
        return read.good


async def test_csv(serving):
    pytest.importorskip("vector2.csv")
    async with serving(App(Sheets, config=f'{TCP}[modules]\nuse = ["csv"]\n')) as (client, _):
        reply = await client.call("GET", "/c/round")
        assert reply.json == [{"at": "08:05:00", "spent": "P1DT1S"}], reply.text


@dataclass
class Note:
    text: str
    amount: int


@unit(path="/n")
class Notes:
    @query(public=True, path="/")
    async def all(self) -> list[str]:
        from vector2.csv import write_csv
        texts = ["=1+1", "+1", "-1", "@SUM(A1)", "\t=1", "a=1", ""]
        return write_csv([Note(one, -5) for one in texts], Note).decode().split("\r\n")


async def test_a_text_is_no_formula_in_a_spreadsheet(serving):
    pytest.importorskip("vector2.csv")
    async with serving(App(Notes, config=f'{TCP}[modules]\nuse = ["csv"]\n')) as (client, _):
        reply = await client.call("GET", "/n")
        assert reply.json == ["text,amount", "'=1+1,-5", "'+1,-5", "'-1,-5", "'@SUM(A1),-5", "\"'\t=1\",-5", "a=1,-5", ",-5", ""], reply.text


@dataclass
class Parts:
    x: int


def test_a_set_of_classes_is_no_answer():
    @unit
    class Bad:
        @query(public=True)
        async def get(self) -> set[Parts]: ...

    async def start():
        async with App(Bad, config=TCP).serve(port=0):
            pass

    with pytest.raises(StartupError, match="set"):
        asyncio.run(start())


PACKED = []


async def test_a_job(tmp_path):
    if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
        pytest.skip("VECTOR2_TEST_ONLY_DB is not set")
    jobs = pytest.importorskip("vector2.jobs")
    from vector2 import testing

    @service
    class Packer:
        @jobs.job
        async def pack(self, at: time, how: timedelta, tags: set[str]) -> None:
            PACKED.append((at, how, tags))

    @unit(path="/j")
    class Desk:
        packer: Packer

        @command(public=True, path="/pack")
        async def pack(self) -> None:
            await self.packer.pack.later(time(9, 30), timedelta(hours=1), {"b", "a"})

    text = (f'{TCP}[modules]\nuse = ["db", "sqlite", "jobs", "testing"]\n'
            f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/jobs_test.db"\n')
    async with testing.Client(file_app(tmp_path, text, Desk, provide=[Packer])) as client:
        assert (await client.post("/j/pack")).status < 300
        await client.run_jobs()
    assert PACKED == [(time(9, 30), timedelta(hours=1), {"a", "b"})]
