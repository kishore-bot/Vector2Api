"""`datetime.time`, `timedelta` and `set[T]` in every input and every answer. The
database is in `test_types_db.py`."""

import datetime
import enum
import os
import uuid
from dataclasses import dataclass, field
from datetime import time, timedelta
from typing import Annotated

import pytest

from conftest import TCP
from vector2 import (
    App, Cookie, CookieSession, Header, MaxLen, Query, Range, StartupError, command, query, unit,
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
async def test_graphql_and_mcp_say_the_types(serving):
    config = f'{TCP}[session]\nkey = "{KEY}"\n[modules]\nuse = ["graphql"]\n[graphql]\nintrospection = true\n'
    async with serving(App(Times, config=config)) as (client, _):
        asked = {"query": '{timesGiven(start: "14:30", length: "PT90M", ids: [2, 1]) {start length ids}}'}
        reply = await client.call("POST", "/graphql", asked)
        assert reply.json == {"data": {"timesGiven": {"start": "14:30:00", "length": "PT1H30M", "ids": [1, 2]}}}, reply.text
        types = await client.call("POST", "/graphql", {"query": "{__schema {types {name}}}"})
        assert {"Time", "Duration"} <= {one["name"] for one in types.json["data"]["__schema"]["types"]}, types.text
