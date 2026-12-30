"""`flow.map`, `filter`, `debounce`, `merge` and `combine`: a flow made from others, for
a loop and for a `@stream`."""

import asyncio
import gc
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from vector2 import (
    App, Caller, Flow, Send, StartupError, combine, command, event, merge, query, stream, unit,
)

TOKENS = {"a": Caller("acme", "u1", ()), "g": Caller("globex", "u2", ())}


@event
@dataclass
class Placed:
    order: int


@event
@dataclass
class Paid:
    order: int


@dataclass
class Alert:
    text: str


@dataclass
class Secretive(Alert):
    hidden: str = "never shown"


def alert(placed: Placed) -> Alert:
    if placed.order == 13:
        raise ValueError("unlucky")
    return Alert(f"order {placed.order}")


@unit
class Orders:
    placed: Send[Placed]
    paid: Send[Paid]

    @command
    async def place(self, order: int) -> int:
        await self.placed(Placed(order))
        return order

    @command
    async def pay(self, order: int) -> int:
        await self.paid(Paid(order))
        return order


# The flows as the app injects them, for the tests that read them directly.
HELD: dict = {}


@unit
class Board:
    placed: Flow[Placed]
    paid: Flow[Paid]

    @stream
    def alerts(self) -> Flow[Alert]:
        return self.placed.filter(lambda one: one.order > 9).map(alert)

    @stream
    def numbers(self) -> Flow[int]:
        return merge(self.placed, self.paid).map(lambda one: one.order)

    @stream
    def secret(self) -> Flow[Alert]:
        return self.placed.map(lambda one: Secretive(f"order {one.order}"))

    @stream
    def wrong(self) -> Flow[Alert]:
        return self.placed.map(lambda one: one.order)

    @query
    async def waits(self) -> list[int]:
        """Reads in the tenant of the request, until 0 comes."""
        steps = HELD["steps"](self.placed, self.paid)
        HELD["ready"].set()
        return [item async for item in steps]


def app() -> App:
    return App(Orders, Board, tokens=TOKENS, config="[server]\nhttp_tcp = true\n")


async def read(client, steps, sends, token="a"):
    """The items of `steps(placed, paid)` while `sends` runs."""
    HELD.update(steps=steps, ready=_Ready())
    answer = asyncio.create_task(client.call("GET", "/board/waits", headers=client.bearer(token)))
    await HELD["ready"].wait()
    await sends()
    return await asyncio.wait_for(answer, 15)


class _Ready:
    """Set in the loop of the app, waited for in this one."""

    def __init__(self) -> None:
        self.done = False

    def set(self) -> None:
        self.done = True

    async def wait(self) -> None:
        while not self.done:
            await asyncio.sleep(0.01)
        await asyncio.sleep(0.05)


def sender(client):
    async def send(what: str, *orders: int, token="a") -> None:
        for order in orders:
            reply = await client.call("POST", f"/orders/{what}?order={order}", headers=client.bearer(token))
            assert reply.status == 200, reply.text
    return send


async def until_zero(flow) -> AsyncIterator[int]:
    async for item in flow:
        if item == 0:
            return
        yield item


async def test_map_and_filter_in_one_tenant(serving):
    async with serving(app()) as (client, _):
        send = sender(client)

        async def sends():
            await send("place", 500, token="g")
            await send("place", 1, 12, 3, 20, -1)

        reply = await read(client, lambda placed, _: until_zero(
            placed.filter(lambda one: one.order > 9 or one.order < 0).map(lambda one: max(one.order, 0))), sends)
        assert reply.json == [12, 20], reply.text


async def test_merge_takes_from_both(serving):
    async with serving(app()) as (client, _):
        send = sender(client)

        async def sends():
            await send("place", 1)
            await send("pay", 2)
            await send("place", 3)
            await send("pay", 0)

        reply = await read(client, lambda placed, paid: until_zero(merge(placed, paid).map(lambda one: one.order)), sends)
        assert reply.json == [1, 2, 3], reply.text


async def test_combine_has_the_newest_of_each(serving):
    async with serving(app()) as (client, _):
        send = sender(client)

        async def sends():
            await send("place", 1, 2)
            await asyncio.sleep(0.1)
            await send("pay", 10)
            await asyncio.sleep(0.1)
            await send("place", 3)
            await asyncio.sleep(0.1)
            await send("pay", -3)

        reply = await read(client, lambda placed, paid: until_zero(
            combine(placed, paid, lambda one, two: one.order + two.order)), sends)
        # 2 + 10, 3 + 10, 3 - 3: nothing before both have one.
        assert reply.json == [12, 13], reply.text


async def test_debounce_gives_the_last_one_after_the_quiet(serving):
    async with serving(app()) as (client, _):
        send = sender(client)

        async def sends():
            await send("place", 1, 2, 3)
            await asyncio.sleep(0.8)
            await send("place", 4, 5)
            await asyncio.sleep(0.8)
            await send("place", 0)

        reply = await read(client, lambda placed, _: until_zero(placed.debounce(0.4).map(lambda one: one.order)), sends)
        assert reply.json == [3, 5], reply.text


async def lines(client, path, sends, count, headers=()):
    """The first items of a stream, as the client gets them."""
    conn = await asyncio.to_thread(client.open, "GET", path, headers={**client.bearer("a"), **dict(headers)})
    try:
        reply = await asyncio.to_thread(conn.getresponse)
        assert reply.status == 200
        await asyncio.sleep(0.2)
        await sends()
        got = []
        while len(got) < count and (line := await asyncio.to_thread(reply.readline)):
            if line.strip():
                got.append(json.loads(line))
        return got
    finally:
        conn.close()


async def test_a_stream_gives_a_flow_with_an_operator(serving):
    async with serving(app()) as (client, _):
        send = sender(client)
        got = await lines(client, "/board/alerts", lambda: send("place", 1, 12, 3, 20), 2)
        assert got == [{"text": "order 12"}, {"text": "order 20"}]

        async def both():
            await send("place", 7)
            await send("pay", 8)
        assert await lines(client, "/board/numbers", both, 2) == [7, 8]
        # Only what is declared goes out, and a wrong item cuts the stream.
        assert await lines(client, "/board/secret", lambda: send("place", 1), 1) == [{"text": "order 1"}]


async def test_an_error_of_the_function_ends_the_stream(serving):
    async with serving(app()) as (client, _):
        send = sender(client)
        for path in ("/board/alerts", "/board/wrong"):
            with pytest.raises(Exception, match="IncompleteRead|closed|EOF|Connection|0 bytes"):
                got = await lines(client, path, lambda: send("place", 13), 1)
                raise AssertionError(got) if got else EOFError("EOF")


class Source:
    """A plain async iterator, as a flow of another service is one."""

    def __init__(self, *items, end=True):
        self.items, self.end, self.closed = list(items), end, False

    def __aiter__(self):
        return self

    async def __anext__(self):
        await asyncio.sleep(0.01)
        if self.items:
            item = self.items.pop(0)
            if isinstance(item, Exception):
                raise item
            return item
        if self.end:
            raise StopAsyncIteration
        await asyncio.sleep(3600)

    def close(self):
        self.closed = True


async def test_the_end_and_an_error_of_a_source():
    assert sorted([one async for one in merge(Source(1, 2), Source(3))]) == [1, 2, 3]
    assert [one async for one in combine(Source(1), Source(2), lambda a, b: a + b)] == [3]
    # Without an item of one there is never a pair.
    assert [one async for one in combine(Source(1), Source(), lambda a, b: a + b)] == []
    # The last item is not lost when the source ends in the quiet.
    assert [one async for one in merge(Source(1), Source(2)).debounce(5)][-1] in (1, 2)
    broken, other = Source(ValueError("gone")), Source(end=False)
    with pytest.raises(ValueError, match="gone"):
        async for _ in merge(broken, other):
            raise AssertionError
    assert broken.closed and other.closed


async def test_a_read_that_is_given_up_loses_nothing():
    slow = Source(1, 2, 3)
    items = aiter(merge(slow, Source(end=False)).map(lambda one: one))
    got = []
    while len(got) < 3:
        try:
            got.append(await asyncio.wait_for(anext(items), 0.004))
        except TimeoutError:
            pass
    assert got == [1, 2, 3]
    items.close()
    with pytest.raises(StopAsyncIteration):
        await anext(items)
    assert slow.closed


async def test_a_waiting_read_ends_when_the_reader_is_closed():
    items = aiter(merge(Source(end=False), Source(end=False)))
    read = asyncio.ensure_future(_next(items))
    await asyncio.sleep(0.05)
    with pytest.raises(RuntimeError, match="one read at a time"):
        await anext(items)
    items.close()
    assert await asyncio.wait_for(read, 5) == "end"
    gc.collect()


async def _next(items):
    try:
        return await anext(items)
    except StopAsyncIteration:
        return "end"


async def test_a_filter_that_drops_all_lets_others_run():
    class Endless:
        """Always has one more, without a wait."""
        def __aiter__(self): return self
        def _take(self): return True, 1
        def close(self): pass
        async def __anext__(self): return 1

    items = aiter(merge(Endless(), Endless()).filter(lambda _: False))
    with pytest.raises(TimeoutError):
        await asyncio.wait_for(anext(items), 0.2)


async def test_wrong_uses_say_what_to_do():
    async def waits(_): ...
    flow = merge(Source(1), Source(2))
    for wrong, words in [
        (lambda: flow.map(waits), "plain def"), (lambda: flow.filter(3), "takes a function"),
        (lambda: merge(Source()), "2 to 32 flows"), (lambda: merge(Source(), [1]), "takes flows, not a list"),
        (lambda: combine(Source(), Source()), "then a function"), (lambda: anext(flow), "Get a reader first"),
    ]:
        with pytest.raises(TypeError, match=words):
            wrong()
    for seconds in (0, -1, float("nan"), 1e9):
        with pytest.raises(ValueError, match="debounce takes seconds"):
            flow.debounce(seconds)
    with pytest.raises(TypeError, match="plain def"):
        async for _ in flow.map(lambda one: waits(one)):
            raise AssertionError
    with pytest.raises(RuntimeError, match="raised"):
        async for _ in merge(Source(1), Source(2)).map(lambda _: next(iter([]))):
            raise AssertionError
    deep = merge(Source(), Source())
    with pytest.raises(ValueError, match="at most 32"):
        for _ in range(40):
            deep = deep.map(lambda one: one)


def test_a_plain_flow_of_another_type_is_still_refused_at_the_start():
    @unit
    class Wrong:
        placed: Flow[Placed]

        @stream
        def live(self) -> Flow[Alert]:
            return self.placed

    with pytest.raises(StartupError, match="Loop over it and yield"):
        App(Orders, Wrong, tokens=TOKENS)
