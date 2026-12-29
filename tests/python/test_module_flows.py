"""A flow of a module, read by the app and given on to a client. Needs the fixture
`flow` installed and VECTOR2_TEST_FLOW set; otherwise it is skipped."""

import asyncio
import http.client
import os

import pytest

if not os.environ.get("VECTOR2_TEST_FLOW"):
    pytest.skip("VECTOR2_TEST_FLOW is not set", allow_module_level=True)

from vector2 import App, Flow, query, stream, unit  # noqa: E402
from vector2._engine import ModuleError, module_call  # noqa: E402
from vector2._engine import module_flow  # noqa: E402
from vector2.errors import Conflict  # noqa: E402
from conftest import TCP  # noqa: E402

CONFIG = TCP + '[modules]\nuse = ["flow"]\n'


@unit
class Numbers:
    @stream(public=True)
    def given(self) -> Flow[int]:
        return module_flow("flow.count/1", (3,))

    @query(public=True)
    async def read(self) -> list[int]:
        return [number async for number in module_flow("flow.count/1", (3,))]


async def test_a_flow_of_a_module_is_read_and_given_on(serving):
    async with serving(App(Numbers, config=CONFIG)) as (client, _):
        assert (await client.call("GET", "/numbers/read")).json == [0, 1, 2]
        assert (await client.call("GET", "/numbers/given")).text.split() == ["0", "1", "2"]


@unit
class Broken:
    @stream(public=True)
    def given(self) -> Flow[int]:
        return module_flow("flow.fail/1", (2,))

    @query(public=True)
    async def read(self) -> list[int]:
        got = []
        try:
            async for number in module_flow("flow.fail/1", (2,)):
                got.append(number)
        except Conflict:
            got.append(-1)
        return got


async def test_a_flow_that_fails_is_never_a_normal_end(serving):
    async with serving(App(Broken, config=CONFIG)) as (client, _):
        assert (await client.call("GET", "/broken/read")).json == [0, 1, -1]
        with pytest.raises(http.client.IncompleteRead) as cut:
            await client.call("GET", "/broken/given")
        assert cut.value.partial.split() == [b"0", b"1"]


@unit
class Endless:
    @stream(public=True)
    def given(self) -> Flow[int]:
        return module_flow("flow.forever/1", ())


async def test_a_client_that_leaves_stops_the_work_of_the_module(serving):
    async with serving(App(Endless, config=CONFIG)) as (client, _):
        before = module_call("flow.dropped/1", (), int)
        connection = await asyncio.to_thread(client.open, "GET", "/endless/given")
        await asyncio.to_thread(connection.getresponse)
        connection.close()
        for _ in range(100):
            if module_call("flow.dropped/1", (), int) > before:
                break
            await asyncio.sleep(0.05)
        assert module_call("flow.dropped/1", (), int) > before


@unit
class Refused:
    @stream(public=True)
    def given(self) -> Flow[int]:
        return module_flow("flow.fail/1", (0,))

    @stream(public=True)
    def slow(self) -> Flow[int]:
        return module_flow("flow.slow/1", (2_000,))


async def test_a_refusal_before_the_first_item_is_an_ordinary_answer(serving):
    async with serving(App(Refused, config=CONFIG)) as (client, _):
        answer = await client.call("GET", "/refused/given")
        assert answer.status == 409
        assert answer.json["error"] == {"code": "E_CONFLICT", "message": "the source broke"}


async def test_a_slow_first_item_does_not_hold_the_head_back(serving):
    async with serving(App(Refused, config=CONFIG)) as (client, _):
        connection = await asyncio.to_thread(client.open, "GET", "/refused/slow")
        started = asyncio.get_running_loop().time()
        answer = await asyncio.to_thread(connection.getresponse)
        assert answer.status == 200
        assert asyncio.get_running_loop().time() - started < 1.9
        assert (await asyncio.to_thread(answer.read)).split() == [b"1"]
        connection.close()
