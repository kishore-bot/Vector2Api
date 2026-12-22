"""`channel`, `Flow` and `seq`: order, waiting, closing and laziness."""

import asyncio
from contextlib import aclosing
from itertools import count

import pytest

from vector2 import ChannelClosed, Flow, channel, scope, seq


class Source:
    """Counts what it produced and how often it was started and closed."""

    def __init__(self, n=None, error_after=None):
        self.n, self.error_after = n, error_after
        self.made = self.started = self.closed = 0

    async def __call__(self):
        self.started += 1
        try:
            for i in count():
                if i == self.n:
                    return
                if i == self.error_after:
                    raise ValueError("source failed")
                await asyncio.sleep(0)
                self.made += 1
                yield i
        finally:
            await asyncio.sleep(0)
            self.closed += 1


async def settle():
    for _ in range(50):
        await asyncio.sleep(0)


async def add_ten(n):
    await asyncio.sleep(0)
    return n + 10


async def is_even(n):
    await asyncio.sleep(0)
    return n % 2 == 0


# Channel


async def test_items_arrive_in_order_and_a_close_keeps_them():
    lines = channel(3)
    for n in range(3):
        await lines.send(n)
    lines.close()
    assert [n async for n in lines] == [0, 1, 2]
    with pytest.raises(ChannelClosed):
        await lines.send(3)


async def test_a_full_channel_makes_the_sender_wait():
    lines = channel(2)
    sent = []

    async def write():
        async with lines:
            for n in range(5):
                await lines.send(n)
                sent.append(n)

    async with asyncio.timeout(5), scope() as s:
        s.start(write())
        await settle()
        assert sent == [0, 1]
        assert await anext(lines) == 0
        await settle()
        assert sent == [0, 1, 2]
        assert [n async for n in lines] == [1, 2, 3, 4]


async def test_a_close_wakes_a_waiting_sender():
    lines = channel(1)
    await lines.send(0)
    sender = asyncio.create_task(lines.send(1))
    await settle()
    lines.close()
    with pytest.raises(ChannelClosed):
        await sender


async def test_readers_share_the_items_and_end_with_the_block():
    async def read(lines):
        return [n async for n in lines]

    async with asyncio.timeout(5), scope() as s:
        async with channel(2) as lines:
            readers = [s.start(read(lines)) for _ in range(2)]
            for n in range(20):
                await lines.send(n)
    got = [reader.value for reader in readers]
    assert sorted(got[0] + got[1]) == list(range(20))
    assert all(part == sorted(part) for part in got)


# Flow


async def test_a_flow_is_cold_and_starts_for_every_reader():
    source = Source(3)
    flow = Flow(source).map(str)
    await settle()
    assert source.started == 0
    assert await flow.collect() == await flow.collect() == ["0", "1", "2"]
    assert (source.started, source.closed) == (2, 2)


async def test_steps_may_be_async():
    flow = Flow(Source(6)).filter(is_even).map(add_ten).filter(lambda n: n > 10).map(str)
    assert await flow.collect() == ["12", "14"]


@pytest.mark.parametrize("n,made", [(0, 0), (2, 2), (9, 4)])
async def test_take_stops_the_source(n, made):
    source = Source(4)
    assert await Flow(source).take(n).collect() == list(range(made))
    assert source.made == made
    assert source.started == source.closed == min(n, 1)


@pytest.mark.parametrize(
    "steps",
    [
        lambda flow: flow,
        lambda flow: flow.map(str).filter(bool),
        lambda flow: flow.buffer(2).map(str),
    ],
)
async def test_leaving_early_closes_the_source_at_once(steps):
    source = Source()
    async with asyncio.timeout(5), aclosing(aiter(steps(Flow(source)))) as items:
        async for _ in items:
            break
    assert source.closed == 1


async def test_a_source_without_a_generator_is_closed_too():
    class Feed:
        closed = False

        def __aiter__(self):
            return self

        async def __anext__(self):
            return 1

        async def aclose(self):
            self.closed = True

    feed = Feed()
    assert await Flow(lambda: feed).take(2).collect() == [1, 1]
    assert feed.closed


async def test_a_buffer_reads_ahead_but_not_further():
    source = Source()
    async with asyncio.timeout(5), aclosing(aiter(Flow(source).buffer(3))) as items:
        assert await anext(items) == 0
        await settle()
        # One was read, three wait, and one stands in front of the full buffer.
        assert source.made == 5
        assert [await anext(items) for _ in range(5)] == [1, 2, 3, 4, 5]


async def test_an_error_comes_after_the_items_before_it():
    for flow in (Flow(Source(error_after=3)), Flow(Source(error_after=3)).buffer(10)):
        got = []
        with pytest.raises(ValueError, match="source failed"):
            async for n in flow:
                got.append(n)
        assert got == [0, 1, 2]


async def test_a_cancelled_reader_leaves_nothing_behind():
    source = Source(1)

    async def then_waits():
        async for n in Flow(source):
            yield n
            await asyncio.sleep(60)

    before = asyncio.all_tasks()
    reader = asyncio.create_task(Flow(then_waits).buffer(2).collect())
    await settle()
    assert source.made == 1
    reader.cancel()
    with pytest.raises(asyncio.CancelledError):
        await reader
    await settle()
    assert source.closed == 1
    assert asyncio.all_tasks() == before


async def test_a_failing_step_closes_the_source():
    source = Source()
    with pytest.raises(ZeroDivisionError):
        await Flow(source).map(lambda n: 1 // (2 - n)).collect()
    assert (source.made, source.closed) == (3, 1)


async def test_collect_has_a_limit():
    assert await Flow(Source(3)).collect(limit=3) == [0, 1, 2]
    source = Source()
    with pytest.raises(ValueError, match="more than 3 items"):
        await Flow(source).collect(limit=3)
    assert (source.made, source.closed) == (4, 1)


# Seq


def test_a_seq_does_only_what_is_needed():
    calls = []

    def double(n):
        calls.append(n)
        return n * 2

    numbers = seq(count()).map(double).filter(lambda n: n % 4 == 0).take(2)
    assert calls == []
    assert numbers.collect() == [0, 4]
    assert calls == [0, 1, 2]


def test_a_seq_over_a_list_can_be_read_again():
    numbers = seq([3, 1, 2]).filter(lambda n: n > 1)
    assert numbers.collect() == list(numbers) == [3, 2]
    assert numbers.take(0).collect() == []


# Wrong use


@pytest.mark.parametrize("size", [0, -1, 1.5, True, None])
def test_sizes_must_be_whole_and_positive(size):
    for use in (channel, Flow(Source()).buffer):
        with pytest.raises(ValueError, match="1 or more"):
            use(size)


def test_other_mistakes():
    for wrong in (-1, 1.5):
        for use in (Flow(Source()).take, seq([]).take):
            with pytest.raises(ValueError, match="0 or more"):
                use(wrong)
    with pytest.raises(TypeError, match="function that returns an async iterator"):
        Flow([1, 2])
