"""The optional AG-UI bridge delegates only declared reads with route access."""

import json
import os

import pytest

if not os.environ.get("VECTOR2_TEST_EXPERIMENTAL"):
    pytest.skip("the experimental protocol modules are not installed", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402


@unit
class Orders:
    @query(allow="orders:read")
    async def read(self) -> str:
        return "orders"

    @query
    async def hidden(self) -> str:
        return "hidden"


def app(enabled: bool) -> App:
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["agui"]\n'
    if enabled:
        config += '[agui]\npermission = "agui:use"\nroutes = ["Orders.read"]\n'
    return App(Orders, config=config, tokens={
        "reader": Caller("test", "reader", ("agui:use", "orders:read")),
        "no-route-permission": Caller("test", "reader", ("agui:use",)),
        "no-door-permission": Caller("test", "reader", ("orders:read",)),
    })


def run(operation: str = "Orders.read") -> dict:
    return {
        "threadId": "fixture", "runId": "run", "messages": [],
        "forwardedProps": {"operation": operation, "arguments": {}},
    }


async def test_disabled_has_no_route(serving):
    async with serving(app(False)) as (client, _):
        assert (await client.call("POST", "/agui", run(), headers=client.bearer("reader"))).status == 404


async def test_uses_verified_door_and_route_access(serving):
    async with serving(app(True)) as (client, _):
        assert (await client.call("POST", "/agui", run())).status == 401
        for token, status in [("no-door-permission", 403), ("no-route-permission", 404)]:
            assert (await client.call("POST", "/agui", run(), headers=client.bearer(token))).status == status
        headers = client.bearer("reader")
        assert (await client.call("POST", "/agui", run("Orders.hidden"), headers=headers)).status == 404
        answer = await client.call("POST", "/agui", run(), headers=headers)
        assert answer.status == 200 and answer.headers["content-type"].startswith("text/event-stream")
        events = [json.loads(line[6:]) for line in answer.text.splitlines() if line.startswith("data: ")]
        assert events[0]["type"] == "RUN_STARTED"
        assert events[4]["type"] == "TOOL_CALL_RESULT" and json.loads(events[4]["content"]) == "orders"
        assert events[-1]["type"] == "RUN_FINISHED"
