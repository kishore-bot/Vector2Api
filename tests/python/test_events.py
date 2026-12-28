"""Stored events. The modules `events` and `postgres` must be installed;
VECTOR2_TEST_DB says that the database is there and VECTOR2_TEST_DB_CONFIG holds
the lines of `[db]`. `VECTOR2_TEST_EVENTS` turns the tests on."""

import asyncio
import json
import os
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Flow, Send, command, event, service, stream, unit
from vector2.errors import Conflict, StartupError

if not os.environ.get("VECTOR2_TEST_EVENTS"):
    pytest.skip("VECTOR2_TEST_EVENTS is not set", allow_module_level=True)

from vector2.events import event_id, listen  # noqa: E402

CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres", "events"]
[db]
{os.environ.get("VECTOR2_TEST_DB_CONFIG", "")}
[events]
poll = "100ms"
"""
TOKENS = {"a": Caller("acme", "ann"), "b": Caller("other", "bob")}
SEEN: list = []


@event(durable=True, key="order")
@dataclass
class Paid:
    order: int
    note: str = ""


@service
class Receipts:
    @listen
    async def send(self, paid: Paid) -> None:
        SEEN.append((paid.order, paid.note, event_id()))


@service
class Broken:
    @listen(retries=0)
    async def fail(self, paid: Paid) -> None:
        raise Conflict("always")


@unit
class Orders:
    paid: Send[Paid]
    flow: Flow[Paid]

    @command
    async def pay(self, order: int, fail: bool = False) -> int:
        await self.paid(Paid(order, "x"))
        if fail:
            raise Conflict("no")
        return order

    @stream
    async def live(self, after: str = "") -> Flow[Paid]:
        return await self.flow.after(after or None)


async def opened(client, path, headers):
    conn = client.open("GET", path, None, headers)
    return await asyncio.to_thread(conn.getresponse)


async def line(answer) -> bytes:
    """The next line that is not the quiet one of the stream."""
    while True:
        found = await asyncio.to_thread(answer.readline)
        if found.startswith((b"id: ", b"data: ")):
            return found


async def until(check):
    for _ in range(100):
        if check():
            return
        await asyncio.sleep(0.05)
    raise AssertionError("nothing came")


def app() -> App:
    SEEN.clear()
    return App(Orders, Receipts, Broken, config=CONFIG, tokens=TOKENS)


async def test_a_listener_gets_an_event_and_a_failed_command_stores_none(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("POST", "/orders/pay?order=1&fail=true", None, client.bearer("a"))).status == 409
        assert (await client.call("POST", "/orders/pay?order=2", None, client.bearer("a"))).status == 200
        await until(lambda: SEEN)
        await asyncio.sleep(0.3)
        # The broken listener did not hold up the other one.
        assert [(order, note) for order, note, _ in SEEN] == [(2, "x")]


async def test_a_reader_goes_on_after_its_last_event(serving):
    async with serving(app()) as (client, _):
        headers = client.bearer("a") | {"accept": "text/event-stream"}
        answer = await opened(client, "/orders/live", headers)
        await client.call("POST", "/orders/pay?order=3", None, client.bearer("a"))
        ident = (await line(answer)).decode().removeprefix("id: ").strip()
        assert json.loads((await line(answer)).removeprefix(b"data: "))["order"] == 3
        answer.close()
        await client.call("POST", "/orders/pay?order=4", None, client.bearer("a"))
        answer = await opened(client, f"/orders/live?after={ident}", headers)
        assert (await line(answer)).startswith(b"id: ")
        assert b'"order":4' in await line(answer)
        answer.close()
        # The id of another tenant is as unknown as any other.
        reply = await client.call("GET", f"/orders/live?after={ident}", None, client.bearer("b"))
        assert reply.status == 409


@pytest.mark.parametrize("options", [{"keep": 1}, {"local": True}, {"latest": True}, {"key": "gone"}])
def test_an_option_that_stored_events_cannot_have_does_not_start(options):
    @event(durable=True, **options)
    @dataclass
    class Wrong:
        order: int

    @unit
    class Sends:
        sent: Send[Wrong]

    with pytest.raises(StartupError):
        App(Sends, config=CONFIG, tokens=TOKENS)


def test_a_listener_needs_a_stored_event():
    @dataclass
    class Plain:
        order: int

    @service
    class Listens:
        @listen
        async def take(self, plain: Plain) -> None: ...

    with pytest.raises(StartupError, match="durable=True"):
        App(Orders, Listens, config=CONFIG, tokens=TOKENS)


@event(durable=True, key="order")
@dataclass
class Step:
    order: int
    number: int


DONE: list = []


@service
class Steps:
    @listen(retries=1, concurrency=4)
    async def run(self, step: Step) -> None:
        # The first one of order 1 always fails, so it becomes dead.
        if (step.order, step.number) == (1, 1):
            DONE.append("try")
            raise Conflict("always")
        DONE.append(step.number)


@unit
class Starts:
    step: Send[Step]

    @command
    async def both(self) -> None:
        await self.step(Step(1, 1))
        await self.step(Step(1, 2))


async def test_an_equal_key_waits_until_the_one_before_is_done_or_dead(serving):
    DONE.clear()
    async with serving(App(Starts, Steps, config=CONFIG, tokens=TOKENS)) as (client, _):
        assert (await client.call("POST", "/starts/both", None, client.bearer("a"))).status in (200, 204)
        await until(lambda: 2 in DONE)
        # Tried twice, then dead, which freed the key for the second.
        assert DONE == ["try", "try", 2]



@unit
class Many:
    step: Send[Step]

    @command
    async def send(self, keys: int) -> None:
        # Two for each key, from 2 on: order 1 always fails.
        for number in (2, 3):
            for order in range(2, 2 + keys):
                await self.step(Step(order, order * 10 + number))


async def test_many_keyed_ends_at_once_keep_the_order_of_every_key(serving):
    DONE.clear()
    async with serving(App(Many, Steps, config=CONFIG, tokens=TOKENS)) as (client, _):
        assert (await client.call("POST", "/many/send", {"keys": 50}, client.bearer("a"))).status in (200, 204)
        await until(lambda: len(DONE) == 100)
        for order in range(2, 52):
            assert DONE.index(order * 10 + 2) < DONE.index(order * 10 + 3)
