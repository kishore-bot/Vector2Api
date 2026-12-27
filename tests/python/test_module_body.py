"""A web answer of a module with a flow as its body. Needs the fixtures `body` and
`flow` installed and VECTOR2_TEST_BODY set; otherwise it is skipped."""

import asyncio
import http.client
import os

import pytest

if not os.environ.get("VECTOR2_TEST_BODY"):
    pytest.skip("VECTOR2_TEST_BODY is not set", allow_module_level=True)

from vector2 import App, query, unit  # noqa: E402
from vector2._engine import module_call  # noqa: E402
from conftest import TCP  # noqa: E402

CONFIG = TCP + '[modules]\nuse = ["flow", "body"]\n'


@unit
class Nothing:
    @query(public=True)
    async def ping(self) -> str:
        return "pong"


def app() -> App:
    return App(Nothing, config=CONFIG)


async def test_a_body_that_ends_and_one_handed_on(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/body?end")
        assert (reply.status, reply.body) == (200, b"one,two")
        assert (await client.call("GET", "/body?handed")).body == bytes([7]) * 12
        # A status of the module's own keeps its body.
        reply = await client.call("GET", "/body?down")
        assert (reply.status, reply.body) == (503, b"later")


async def test_a_failure_before_the_first_piece_has_its_status(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/body?early")).status == 404


async def test_a_failure_in_the_middle_is_never_a_normal_end(serving):
    async with serving(app()) as (client, _):
        with pytest.raises(http.client.IncompleteRead) as cut:
            await client.call("GET", "/body?middle")
        assert cut.value.partial == b"one,"


async def test_a_client_that_leaves_closes_the_flow(serving):
    async with serving(app()) as (client, _):
        before = module_call("body.closed/1", (), int)
        connection = await asyncio.to_thread(client.open, "GET", "/body?forever")
        await asyncio.to_thread(connection.getresponse)
        connection.close()
        for _ in range(100):
            if module_call("body.closed/1", (), int) > before:
                break
            await asyncio.sleep(0.05)
        assert module_call("body.closed/1", (), int) > before
