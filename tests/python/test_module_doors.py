"""Doors of the engine, as a module meets them: `engine.routes/1`, `engine.call/1`
and `[[routes]]`. Needs the fixture `door` installed and VECTOR2_TEST_DOOR set;
otherwise it is skipped."""

import asyncio
import json
import os
from dataclasses import dataclass
from urllib.parse import quote

import pytest

if not os.environ.get("VECTOR2_TEST_DOOR"):
    pytest.skip("VECTOR2_TEST_DOOR is not set", allow_module_level=True)

from vector2 import App, Caller, _loop, command, on_success, query, unit  # noqa: E402
from vector2._engine import module_ask  # noqa: E402
from vector2.errors import StartupError  # noqa: E402

CONFIG = """[server]
http_tcp = true
[modules]
use = ["door"]
"""
TOKENS = {"a": Caller("one", "ann")}


@dataclass
class Item:
    name: str


@dataclass
class Changed:
    id: int
    name: str
    loud: bool
    user: str


@dataclass
class Answered:
    status: int
    body: str


async def ask_door(number: int, given: str) -> Answered:
    """Calls route `number` for the caller of this request, through the module."""
    status, body = await module_ask("door.act/1", (_loop.asker.get(), number, given.encode()), None, "")
    return Answered(status, body.decode())


@unit
class Shop:
    @command(path="/{id}")
    async def change(self, id: int, item: Item, caller: Caller, loud: bool = False) -> Changed:
        """Renames one item."""
        return Changed(id, item.name, loud, caller.user_id)

    @query
    async def listed(self) -> list[str]:
        return [json.dumps(row) for row in await module_ask("door.routes/1", (), None, "")]

    @query
    async def act(self, number: int, given: str = "{}") -> Answered:
        return await ask_door(number, given)

    @query
    async def again(self, number: int) -> Answered:
        # Calls itself through the module until the engine stops the circle.
        return await ask_door(number, json.dumps({"number": number}))


# What the calls of `after_poke` were answered with.
FOLLOWED: list[int] = []


@unit
class Poke:
    @query
    async def poke(self, number: int) -> int:
        return number


@unit
class After:
    @on_success(Poke.poke)
    async def after_poke(self, number: int) -> None:
        # Bounded, so a circle that nothing stops ends the test all the same.
        if len(FOLLOWED) < 30:
            FOLLOWED.append((await ask_door(number, json.dumps({"number": number}))).status)


def app(config: str = CONFIG) -> App:
    return App(Shop, Poke, After, tokens=TOKENS, config=config)


async def rows(client) -> dict:
    reply = await client.call("GET", "/shop/listed", headers=client.bearer("a"))
    assert reply.status == 200, reply.body
    return {row[1]: row for row in map(json.loads, reply.json)}


async def acted(client, number: int, given: dict) -> Answered:
    address = f"/shop/act?number={number}&given={quote(json.dumps(given), safe='')}"
    reply = await client.call("GET", address, headers=client.bearer("a"))
    assert reply.status == 200, reply.body
    return Answered(**reply.json)


async def test_routes_say_what_they_take_and_give(serving):
    async with serving(app()) as (client, _):
        row = (await rows(client))["Shop.change"]
        _, _, method, path, read, stream, public, allow, about, given, answer = row
        assert (method, path, read, stream, public, allow) == ("POST", "/shop/{id}", False, False, False, None)
        assert about == "Renames one item."
        given, answer = json.loads(given), json.loads(answer)
        assert set(given["properties"]) == {"id", "item", "loud"}
        assert given["required"] == ["id", "item"]
        assert given["additionalProperties"] is False
        assert answer["properties"]["user"]["type"] == "string"


async def test_a_call_takes_the_parameters_by_name_and_the_caller_of_the_asker(serving):
    async with serving(app()) as (client, _):
        number = (await rows(client))["Shop.change"][0]
        found = await acted(client, number, {"id": 3, "item": {"name": "x"}, "loud": True})
        assert found.status == 200
        assert json.loads(found.body) == {"id": 3, "name": "x", "loud": True, "user": "ann"}
        refused = await acted(client, number, {"id": 3, "item": {"name": "x"}, "more": 1})
        assert refused.status == 422
        missing = await acted(client, number, {"item": {"name": "x"}})
        assert missing.status == 422


async def test_a_web_path_of_a_module_has_no_number(serving):
    async with serving(app()) as (client, _):
        past = len(await rows(client))
        address = f"/shop/act?number={past}&given=%7B%7D"
        reply = await client.call("GET", address, headers=client.bearer("a"))
        assert (reply.status, reply.error) == (404, "E_NOT_FOUND")


async def test_a_circle_through_a_handler_stops_at_eight(serving):
    async with serving(app()) as (client, _):
        number = (await rows(client))["Shop.again"][0]
        reply = await client.call("GET", f"/shop/again?number={number}", headers=client.bearer("a"))
        assert reply.status == 200
        answer, calls = reply.json, 1
        while answer["status"] == 200:
            answer, calls = json.loads(answer["body"]), calls + 1
        assert answer["status"] == 422
        assert calls == 9


async def test_a_circle_through_on_success_stops_at_eight(serving):
    FOLLOWED.clear()
    async with serving(app()) as (client, _):
        number = (await rows(client))["Poke.poke"][0]
        reply = await client.call("GET", f"/poke/poke?number={number}", headers=client.bearer("a"))
        assert reply.status == 200, reply.body
        async with asyncio.timeout(10):
            # On a busy computer an older answer may be noted after the refusal.
            while 422 not in FOLLOWED or len(FOLLOWED) < 9:
                await asyncio.sleep(0.01)
    assert sorted(FOLLOWED) == [200] * 8 + [422]


async def test_a_public_module_route_answers_without_a_caller(serving):
    async with serving(app()) as (client, _):
        for headers, known in (({}, "no"), (client.bearer("a"), "yes"), (client.bearer("wrong"), "no")):
            reply = await client.call("POST", "/door", body=b"{}", headers=headers)
            assert reply.status == 201
            assert reply.headers["x-door-asker"] == known
        too_large = await client.call("POST", "/door", body=b"x" * 17)
        assert too_large.status == 413
        refused = await client.call("GET", "/door", headers=client.bearer("wrong"))
        assert refused.status == 401


async def test_the_path_of_the_section_moves_the_module_routes(serving):
    async with serving(app(CONFIG + '[door]\npath = "/moved"\n')) as (client, _):
        assert (await client.call("POST", "/moved", body=b"{}")).status == 201
        assert (await client.call("POST", "/door", body=b"{}")).status == 404


def test_a_path_that_the_app_answers_is_refused_and_names_both():
    @unit(path="/")
    class Any:
        @query(path="/{name}")
        async def one(self, name: str) -> str:
            return name

    with pytest.raises(StartupError, match="Any.one"):
        App(Any, tokens=TOKENS, config=CONFIG)
