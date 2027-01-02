"""`Send`, `Flow` and `@event`: each tenant has its own events on every way in,
a command sends after it ends well, and a wrong app does not start."""

import asyncio
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Protocol

import pytest

from vector2 import (
    App, Call, Caller, Conflict, Flow, Send, StartupError, around, command, contract, event, query, service,
    stream, unit,
)
from conftest import TCP

ACME = Caller("acme", "u1", ())
GLOBEX = Caller("globex", "u2", ())
TOKENS = {"a": ACME, "g": GLOBEX}


@event
@dataclass
class Placed:
    order: int


@event(keep=5)
@dataclass
class Kept:
    order: int


@event(latest=True)
@dataclass
class Level:
    value: int


@around
class Failing:
    """Fails after the handler, as a commit can."""

    async def around(self, call: Call) -> AsyncIterator[None]:
        yield
        if call.handler == "Orders.late":
            raise Conflict("the commit failed")


@around
class Swallowing:
    async def around(self, call: Call) -> AsyncIterator[None]:
        try:
            yield
        except Conflict:
            pass


@unit(around=(Failing,))
class Orders:
    placed: Send[Placed]
    kept: Send[Kept]
    level: Send[Level]

    @command
    async def place(self, order: int) -> int:
        await self.placed(Placed(order))
        self.kept(Kept(order))
        self.level(Level(order))
        return order

    @command
    async def broken(self, order: int) -> int:
        self.placed(Placed(order))
        raise Conflict("no")

    @command
    async def late(self, order: int) -> int:
        self.placed(Placed(order))
        return order

    @command
    async def left_behind(self, order: int) -> int:
        async def later():
            await asyncio.sleep(0.05)
            self.placed(Placed(order))

        task = asyncio.create_task(later())
        KEEP.add(task)
        return order

    @command
    async def many(self) -> int:
        for order in range(1025):
            self.placed(Placed(order))
        return 0

    @query
    async def asked(self) -> int:
        self.placed(Placed(0))
        return 0


KEEP: set = set()


@unit(around=(Swallowing,))
class Quiet:
    placed: Send[Placed]

    @command
    async def place(self) -> int:
        self.placed(Placed(9))
        raise Conflict("swallowed")


@unit
class Board:
    placed: Flow[Placed]
    kept: Flow[Kept]
    level: Flow[Level]

    @stream
    def live(self) -> Flow[Placed]:
        return self.placed

    @stream
    async def looped(self) -> AsyncIterator[Placed]:
        async for one in self.placed:
            yield one

    @stream
    def replay(self) -> Flow[Kept]:
        return self.kept

    @stream
    def newest(self) -> Flow[Level]:
        return self.level


def app(**more) -> App:
    return App(Orders, Quiet, Board, tokens=TOKENS, config=TCP, **more)


async def first_line(client, path: str, token: str, act) -> dict:
    """The first event of a stream, after `act` ran while it was open."""
    connection = await asyncio.to_thread(client.open, "GET", path, None, client.bearer(token))
    response = await asyncio.to_thread(connection.getresponse)
    assert response.status == 200
    await act()
    try:
        while not (line := await asyncio.to_thread(response.readline)).strip():
            assert line, "the stream ended without an event"
        return json.loads(line)
    finally:
        connection.close()


@pytest.mark.parametrize("path", ["/board/live", "/board/looped"])
async def test_a_reader_gets_only_the_events_of_its_tenant(serving, path):
    async with serving(app()) as (client, _):
        async def act():
            await client.call("POST", "/orders/place?order=1", None, client.bearer("g"))
            await client.call("POST", "/orders/place?order=2", None, client.bearer("a"))

        assert await first_line(client, path, "a", act) == {"order": 2}


@pytest.mark.parametrize("path", ["/board/replay", "/board/newest"])
async def test_old_events_are_replayed_to_their_tenant_only(serving, path):
    async with serving(app()) as (client, _):
        await client.call("POST", "/orders/place?order=2", None, client.bearer("a"))
        await client.call("POST", "/orders/place?order=1", None, client.bearer("g"))

        async def act():
            pass

        line = await first_line(client, path, "a", act)
        assert line in ({"order": 2}, {"value": 2})


@pytest.mark.parametrize("path", ["/orders/broken?order=1", "/orders/late?order=1", "/quiet/place"])
async def test_a_command_that_ends_badly_sends_nothing(serving, path):
    async with serving(app()) as (client, _):
        async def act():
            await client.call("POST", path, None, client.bearer("a"))
            await client.call("POST", "/orders/place?order=2", None, client.bearer("a"))

        assert await first_line(client, "/board/live", "a", act) == {"order": 2}


async def test_a_task_left_behind_sends_for_its_tenant(serving):
    async with serving(app()) as (client, _):
        async def act():
            await client.call("POST", "/orders/left-behind?order=7", None, client.bearer("a"))

        assert await first_line(client, "/board/live", "a", act) == {"order": 7}


async def test_a_query_cannot_send(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/orders/asked", None, client.bearer("a"))).status == 500


@contract
class Shipping(Protocol):
    @command
    async def ship(self, order: int) -> None: ...


@service
class ShippingService(Shipping):
    placed: Send[Placed]

    async def ship(self, order: int) -> None:
        await self.placed(Placed(order))


@unit
class Shop:
    shipping: Shipping
    placed: Flow[Placed]

    @command
    async def buy(self, order: int) -> int:
        """Reads the events of its own tenant only."""
        events = aiter(self.placed)
        await self.shipping.ship(order)
        return (await asyncio.wait_for(anext(events), 1)).order


async def test_a_contract_call_sends_for_the_tenant_of_the_request(serving):
    shop = App(Orders, Board, Shop, tokens=TOKENS, config=TCP)
    async with serving(shop) as (client, _):
        async def act():
            await client.call("POST", "/shop/buy?order=8", None, client.bearer("g"))
            assert (await client.call("POST", "/shop/buy?order=3", None, client.bearer("a"))).json == 3

        assert await first_line(client, "/board/live", "a", act) == {"order": 3}


@unit
class Open:
    placed: Send[Placed]

    @command(public=True)
    async def place(self) -> int:
        await self.placed(Placed(1))
        return 1


async def test_without_a_tenant_nothing_is_sent(serving):
    async with serving(App(Open, config=TCP)) as (client, _):
        assert (await client.call("POST", "/open/place")).status == 500


@event(durable=True)
@dataclass
class Forever:
    order: int


@unit
class Durable:
    sent: Send[Forever]


@unit
class Plain:
    sent: Send[int]


@pytest.mark.parametrize(("units", "text"), [(Durable, "vector2 install events"), (Plain, "not an event")])
def test_a_wrong_event_does_not_start(units, text):
    with pytest.raises(StartupError, match=text):
        App(units, config=TCP)


def test_several_workers_need_local_events():
    with pytest.raises(StartupError, match="local=True"):
        App(Open, config=TCP + "workers = 2\n")._enforce()
    # `serve` asks the same rules as `run`.
    with pytest.raises(StartupError, match="workers"):
        App(Open, config=TCP + "workers = 2\n").serve(port=0)


async def test_one_request_holds_1024_events_at_most(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("POST", "/orders/many", None, client.bearer("a"))).status == 500


@event(shared=True)
@dataclass
class News:
    number: int


@unit
class Readers:
    send: Send[News]
    news: Flow[News]

    @command(public=True)
    async def timed_out(self) -> int:
        events = aiter(self.news)
        try:
            await asyncio.wait_for(anext(events), 0.01)
        except TimeoutError:
            pass
        await self.send(News(7))
        return (await asyncio.wait_for(anext(events), 1)).number

    @command(public=True)
    async def slow(self) -> int:
        events = aiter(self.news)
        for number in range(1100):
            self.send(News(number))
        await anext(events)
        return events.missed


async def test_a_cancelled_read_loses_nothing_and_shared_needs_no_tenant(serving):
    async with serving(App(Readers, config=TCP)) as (client, _):
        assert (await client.call("POST", "/readers/timed-out")).json == 7


async def test_a_slow_reader_loses_the_oldest_and_knows_it(serving):
    async with serving(App(Readers, config=TCP)) as (client, _):
        assert (await client.call("POST", "/readers/slow")).json == 1100 - 1024


@pytest.mark.parametrize("path", ["/board/live", "/board/looped"])
async def test_a_stop_gives_what_is_held_and_then_the_end(serving, path):
    async with serving(app()) as (client, server):
        connection = await asyncio.to_thread(client.open, "GET", path, None, client.bearer("a"))
        response = await asyncio.to_thread(connection.getresponse)
        await client.call("POST", "/orders/place?order=4", None, client.bearer("a"))
        server.stop()
        body = await asyncio.to_thread(response.read)
        connection.close()
    assert [json.loads(line) for line in body.split(b"\n") if line.strip()] == [{"order": 4}]


@unit
class Unread:
    sent: Send[Placed]


def test_a_type_that_nobody_reads_is_a_warning():
    assert any("nobody gets" in line for line in App(Unread, config=TCP)._enforce())


@contract
class Asking(Protocol):
    @query
    async def ask(self) -> int: ...


@service
class AskingService(Asking):
    placed: Send[Placed]

    async def ask(self) -> int:
        await self.placed(Placed(1))
        return 1


@unit
class Asker:
    asking: Asking

    @command
    async def run(self) -> int:
        return await self.asking.ask()


async def test_a_query_of_a_contract_cannot_send(serving):
    async with serving(App(Asker, tokens=TOKENS, config=TCP)) as (client, _):
        assert (await client.call("POST", "/asker/run", None, client.bearer("a"))).status == 500


@contract
class Feed(Protocol):
    @query
    async def placed(self) -> Flow[Placed]: ...


@service
class FeedService(Feed):
    events: Flow[Placed]

    async def placed(self) -> Flow[Placed]:
        return self.events


KEPT: list = []


@unit
class Watcher:
    feed: Feed

    @stream
    async def live(self) -> Flow[Placed]:
        return await self.feed.placed()

    @query
    async def left(self) -> int:
        KEPT.append(await self.feed.placed())
        return 0


def watching() -> App:
    return App(Orders, Watcher, tokens=TOKENS, config=TCP)


async def test_a_flow_of_a_contract_goes_to_the_client_for_its_tenant(serving):
    async with serving(watching()) as (client, _):
        async def act():
            await client.call("POST", "/orders/place?order=1", None, client.bearer("g"))
            await client.call("POST", "/orders/place?order=2", None, client.bearer("a"))

        assert await first_line(client, "/watcher/live", "a", act) == {"order": 2}


async def test_a_flow_of_a_contract_ends_with_its_caller(serving):
    async with serving(watching()) as (client, _):
        await client.call("GET", "/watcher/left", None, client.bearer("a"))
        with pytest.raises(StopAsyncIteration):
            await asyncio.wait_for(anext(KEPT.pop()), 1)


def test_a_command_of_a_contract_answers_no_flow():
    # Inside the test: a wrong contract of this module would stop every app here.
    @contract
    class Writing(Protocol):
        @command
        async def placed(self) -> Flow[Placed]: ...

    @service
    class WritingService(Writing):
        events: Flow[Placed]

        async def placed(self) -> Flow[Placed]:
            return self.events

    @unit
    class Writes:
        feed: Writing

    with pytest.raises(StartupError, match="only reads"):
        App(Writes, provide=[WritingService], config=TCP)
