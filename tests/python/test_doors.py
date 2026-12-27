"""Doors of the engine: a module asks the engine for the routes of the app and
calls one of them with the caller of the request, and a module answers a web path
of its own (`[[routes]]`). Needs the fixture `door` installed and VECTOR2_TEST_DOOR
set; otherwise it is skipped.

The fixture's module.toml must give `door.routes/1`, `door.call/1` and `door.web/1`,
and a `[[routes]]` with method GET, path /door and service door.web/1.
"""

import os

import pytest

if not os.environ.get("VECTOR2_TEST_DOOR"):
    pytest.skip("VECTOR2_TEST_DOOR is not set", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402
from vector2._engine import module_ask  # noqa: E402

CONFIG = """[server]
http_tcp = true
[modules]
use = ["door"]
"""
TOKENS = {"a": Caller("one", "ann")}
Cell = int | str | bool | None
Row = list[Cell]


@unit
class Shop:
    @query
    async def ping(self) -> str:
        return "pong"

    @query
    async def listed(self) -> list[Row]:
        # The routes as the engine gives them to the module: one list for each route.
        return await module_ask("door.routes/1", (), None, "")

    @query
    async def through_module(self, number: int) -> list[Cell]:
        # NULL handle: a route that needs a caller is refused as the engine refuses it.
        return await module_ask("door.call/1", (number, None, b""), None, "")


def app():
    return App(Shop, tokens=TOKENS, config=CONFIG)


async def test_routes_lists_the_app_routes(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/shop/listed", headers=client.bearer("a"))
        assert reply.status == 200
        names = [row[1] for row in reply.json]
        assert "Shop.ping" in names
        assert "Shop.listed" in names


async def test_a_module_route_answers_its_web_path(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/door", headers=client.bearer("a"))
        assert reply.status == 201
        assert reply.headers["x-door"] == "1"
        assert reply.body == b"door"


async def test_a_wrong_token_on_a_module_route_is_refused(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/door", headers=client.bearer("wrong"))
        assert reply.status == 401


async def test_engine_call_without_a_handle_refuses_a_closed_route(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/shop/ping", headers=client.bearer("a"))
        assert reply.status == 200
        # Route 0 is Shop.ping, which is closed: without a handle the engine says 401.
        listed = await client.call("GET", "/shop/listed", headers=client.bearer("a"))
        closed = [row[0] for row in listed.json if row[1] == "Shop.ping"][0]
        answer = await client.call("GET", f"/shop/through-module?number={closed}", headers=client.bearer("a"))
        assert answer.status == 200
        assert answer.json[0] == 401
