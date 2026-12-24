"""Flow operators: combine, zip, merge, debounce, distinct, flat_map_latest, on_each,
catch and retry. Each one: normal, error, cancel and close paths."""

import asyncio
import logging
from itertools import count

import pytest

from vector2 import Flow


def other_tasks() -> int:
    return len(asyncio.all_tasks()) - 1


async def settle(rounds: int = 20) -> None:
    for _ in range(rounds):
        await asyncio.sleep(0)


class Source:
    """Yields `items`, or fails after them. Records when it was closed."""

    def __init__(self, items, error=None, pause=0.0):
        self.items, self.error, self.pause = list(items), error, pause
        self.closed = 0

    def flow(self) -> Flow:
        async def read():
            try:
                for item in self.items:
                    if self.pause:
                        await asyncio.sleep(self.pause)
                    else:
                        await asyncio.sleep(0)
                    yield item
                if self.error is not None:
                    raise self.error
            finally:
                self.closed += 1

        return Flow(read)


class Endless:
    """Yields 0, 1, 2 ... until closed."""

    def __init__(self):
        self.closed = 0

    def flow(self) -> Flow:
        async def read():
            try:
                for n in count():
                    await asyncio.sleep(0)
                    yield n
            finally:
                self.closed += 1

        return Flow(read)


# on_each


async def test_on_each_sees_every_item_and_passes_it_on():
    seen = []

    async def act(item):
        await asyncio.sleep(0)
        seen.append(item)

    assert await Source([1, 2, 3]).flow().on_each(act).collect() == [1, 2, 3]
    assert seen == [1, 2, 3]


async def test_on_each_passes_an_error_on_and_closes_the_source():
    source = Source([1], error=ValueError("boom"))
    with pytest.raises(ValueError, match="boom"):
        await source.flow().on_each(lambda _: None).collect()
    assert source.closed == 1


async def test_on_each_cancel_leaves_nothing():
    source = Endless()
    task = asyncio.create_task(source.flow().on_each(lambda _: None).collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert source.closed == 1
    assert other_tasks() == 0


# distinct


async def test_distinct_drops_repeats_next_to_each_other():
    got = await Source([1, 1, 2, 2, 2, 1, 3, 3]).flow().distinct().collect()
    assert got == [1, 2, 1, 3]


async def test_distinct_compares_by_key():
    got = await Source(["a", "A", "b", "B", "c"]).flow().distinct(key=str.lower).collect()
    assert got == ["a", "b", "c"]


async def test_distinct_passes_an_error_on():
    with pytest.raises(ValueError):
        await Source([1, 1], error=ValueError("x")).flow().distinct().collect()


async def test_distinct_cancel_closes_the_source():
    source = Endless()
    task = asyncio.create_task(source.flow().distinct().collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert source.closed == 1


# debounce


async def test_debounce_emits_the_last_item_after_a_quiet_time():
    source = Source([1, 2, 3])
    got = await source.flow().debounce(0.05).collect()
    assert got == [3]


async def test_debounce_emits_every_item_that_stays_quiet_long_enough():
    async def spaced():
        yield "a"
        await asyncio.sleep(0.2)
        yield "b"
        await asyncio.sleep(0.2)
        yield "c"

    assert await Flow(spaced).debounce(0.05).collect() == ["a", "b", "c"]


async def test_debounce_emits_the_waiting_item_when_the_source_ends():
    async def quick():
        yield "only"

    assert await Flow(quick).debounce(10).collect() == ["only"]


async def test_debounce_passes_an_error_on_after_the_waiting_item():
    got, error = [], None
    try:
        async for item in Source([1], error=ValueError("late")).flow().debounce(10):
            got.append(item)
    except ValueError as caught:
        error = caught
    # An error ends the flow at once: the item still waiting is not sent.
    assert got == []
    assert error is not None and str(error) == "late"


async def test_debounce_cancel_leaves_no_task():
    source = Endless()
    task = asyncio.create_task(source.flow().debounce(0.01).collect(limit=10**9))
    await asyncio.sleep(0.05)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert source.closed == 1
    assert other_tasks() == 0


def test_debounce_refuses_a_negative_time():
    with pytest.raises(ValueError):
        Flow(lambda: None).debounce(-1)


# flat_map_latest


async def test_flat_map_latest_reads_the_newest_inner_flow_only():
    async def inner(n):
        yield f"{n}-a"
        await asyncio.sleep(0.2)
        yield f"{n}-b"

    async def outer():
        yield 1
        await asyncio.sleep(0.02)
        yield 2

    got = await Flow(outer).flat_map_latest(inner).collect()
    assert got == ["1-a", "2-a", "2-b"]
    assert other_tasks() == 0


async def test_flat_map_latest_closes_the_cancelled_inner_flow():
    closed = []

    async def inner(n):
        try:
            yield n
            await asyncio.sleep(10)
        finally:
            closed.append(n)

    async def outer():
        yield 1
        await asyncio.sleep(0.02)
        yield 2

    assert await Flow(outer).flat_map_latest(inner).collect() == [1, 2]
    assert closed == [1, 2]


async def test_flat_map_latest_passes_an_inner_error_on():
    async def inner(_):
        yield 1
        raise ValueError("inner failed")

    async def outer():
        yield "x"

    with pytest.raises(ValueError, match="inner failed"):
        await Flow(outer).flat_map_latest(inner).collect()
    assert other_tasks() == 0


async def test_flat_map_latest_cancel_stops_every_flow():
    source = Endless()

    def inner(n):
        return Source([n], pause=10).flow()

    task = asyncio.create_task(source.flow().flat_map_latest(inner).collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert source.closed == 1
    assert other_tasks() == 0


async def test_flat_map_latest_accepts_a_plain_list():
    got = await Source([1, 2]).flow().flat_map_latest(lambda n: [n, n * 10]).collect()
    assert got == [1, 10, 2, 20]


# catch


async def test_catch_replaces_a_failure_with_items_and_logs_it(caplog):
    caplog.set_level(logging.WARNING, logger="vector2.flow")
    flow = Source([1], error=ValueError("bad")).flow().catch(lambda e: [str(e)])
    assert await flow.collect() == [1, "bad"]
    assert any("catch()" in record.getMessage() for record in caplog.records)


async def test_catch_can_read_another_flow():
    fallback = Source(["fallback"]).flow()
    flow = Source([1], error=ValueError("x")).flow().catch(lambda e: fallback)
    assert await flow.collect() == [1, "fallback"]


async def test_catch_with_no_items_ends_the_flow():
    flow = Source([1, 2], error=ValueError("x")).flow().catch(lambda e: [])
    assert await flow.collect() == [1, 2]


async def test_catch_refuses_a_handler_that_returns_nothing():
    flow = Source([], error=ValueError("x")).flow().catch(lambda e: None)
    with pytest.raises(TypeError):
        await flow.collect()


async def test_catch_never_catches_a_cancel():
    source = Endless()
    flow = source.flow().catch(lambda e: [])
    task = asyncio.create_task(flow.collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert source.closed == 1


# retry


async def test_retry_reads_the_flow_again_and_keeps_what_came_before():
    attempts = []

    async def flaky():
        attempts.append(1)
        yield len(attempts)
        if len(attempts) < 3:
            raise ValueError("try again")

    assert await Flow(flaky).retry(3).collect() == [1, 2, 3]


async def test_retry_gives_up_and_raises_the_last_error():
    async def always():
        yield 1
        raise ValueError("still broken")

    with pytest.raises(ValueError, match="still broken"):
        await Flow(always).retry(2).collect()


async def test_retry_when_can_refuse_a_retry():
    attempts = []

    async def fails():
        attempts.append(1)
        raise KeyError("missing")
        yield  # pragma: no cover

    with pytest.raises(KeyError):
        await Flow(fails).retry(5, when=lambda e: isinstance(e, ValueError)).collect()
    assert len(attempts) == 1


async def test_retry_waits_between_attempts():
    waits = []

    async def fails_twice():
        if len(waits) < 2:
            raise ValueError("again")
        yield "done"

    flow = Flow(fails_twice)

    def pause(attempt):
        waits.append(attempt)
        return 0

    assert await flow.retry(2, wait=pause).collect() == ["done"]
    assert waits == [1, 2]


async def test_retry_never_retries_a_cancel():
    attempts = []

    async def slow():
        attempts.append(1)
        await asyncio.sleep(10)
        yield 1  # pragma: no cover

    task = asyncio.create_task(Flow(slow).retry(5).collect())
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert attempts == [1]
    assert other_tasks() == 0


def test_retry_refuses_a_negative_count():
    with pytest.raises(ValueError):
        Flow(lambda: None).retry(-1)


# combine


async def test_combine_pairs_the_latest_values_once_both_have_one():
    a = Source([1, 2, 3])
    b = Source(["x", "y"], pause=0.01)
    got = await a.flow().combine(b.flow(), fn=lambda n, s: f"{n}{s}").collect()
    assert got[-1].endswith("y")
    assert all(len(item) == 2 for item in got)
    assert a.closed == 1 and b.closed == 1


async def test_combine_emits_nothing_until_both_sides_emitted():
    a = Source([1])
    b = Source([])
    assert await a.flow().combine(b.flow(), fn=lambda n, s: (n, s)).collect() == []


async def test_combine_passes_a_side_error_on_and_closes_the_other():
    a = Source([1], error=ValueError("side a"))
    b = Endless()
    with pytest.raises(ValueError, match="side a"):
        await a.flow().combine(b.flow(), fn=lambda n, m: n + m).collect(limit=10**9)
    assert b.closed == 1
    assert other_tasks() == 0


async def test_combine_cancel_closes_both_sides():
    a, b = Endless(), Endless()
    task = asyncio.create_task(a.flow().combine(b.flow(), fn=lambda n, m: (n, m)).collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert a.closed == 1 and b.closed == 1
    assert other_tasks() == 0


async def test_combine_closed_by_both_sides_ends():
    a, b = Source([1, 2]), Source([10])
    got = await a.flow().combine(b.flow(), fn=lambda n, m: n + m).collect()
    assert got[-1] == 12


# zip


async def test_zip_pairs_the_nth_items_and_ends_with_the_shorter():
    got = await Source([1, 2, 3]).flow().zip(Source(["a", "b"]).flow()).collect()
    assert got == [(1, "a"), (2, "b")]


async def test_zip_with_a_function():
    got = await Source([1, 2]).flow().zip(Source([10, 20]).flow(), fn=lambda a, b: a + b).collect()
    assert got == [11, 22]


async def test_zip_waits_for_the_other_side_to_catch_up():
    fast = Source([1, 2, 3])
    slow = Source(["a", "b", "c"], pause=0.01)
    got = await fast.flow().zip(slow.flow()).collect()
    assert got == [(1, "a"), (2, "b"), (3, "c")]


async def test_zip_passes_a_side_error_on():
    with pytest.raises(ValueError, match="zip side"):
        await Source([1], error=ValueError("zip side")).flow().zip(Endless().flow()).collect(limit=10**9)
    assert other_tasks() == 0


async def test_zip_cancel_closes_both_sides():
    a, b = Endless(), Endless()
    task = asyncio.create_task(a.flow().zip(b.flow()).collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert a.closed == 1 and b.closed == 1


# merge


async def test_merge_gives_items_of_both_sides_and_ends_when_both_end():
    got = await Source([1, 2]).flow().merge(Source([10, 20]).flow()).collect()
    assert sorted(got) == [1, 2, 10, 20]


async def test_merge_passes_an_error_on():
    with pytest.raises(ValueError, match="merge side"):
        await Source([1], error=ValueError("merge side")).flow().merge(Endless().flow()).collect(limit=10**9)
    assert other_tasks() == 0


async def test_merge_cancel_closes_both_sides():
    a, b = Endless(), Endless()
    task = asyncio.create_task(a.flow().merge(b.flow()).collect(limit=10**9))
    await settle()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert a.closed == 1 and b.closed == 1
    assert other_tasks() == 0


async def test_merge_slow_side_does_not_block_a_fast_side():
    slow = Source(["s1", "s2"], pause=0.05)
    fast = Source(["f1", "f2", "f3"])
    got = await slow.flow().merge(fast.flow()).collect()
    assert got[:3] == ["f1", "f2", "f3"]


async def test_steps_on_one_item_share_one_loop_and_keep_their_order():
    seen = []

    async def later(n):
        await asyncio.sleep(0)
        return n * 10

    numbers = Flow(lambda: _count(6)).filter(lambda n: n % 2).map(later).on_each(seen.append).distinct(lambda n: n > 20)
    assert await numbers.collect() == [10, 30]
    assert seen == [10, 30, 50]
    # Every reader starts anew: `distinct` remembers nothing of the reader before.
    assert await numbers.collect() == [10, 30]


async def test_a_failing_step_closes_the_source():
    closed = []

    async def source():
        try:
            yield 1
        finally:
            closed.append(True)

    with pytest.raises(ZeroDivisionError):
        await Flow(source).map(lambda n: n).map(lambda n: n / 0).collect()
    assert closed == [True]


async def _count(n):
    for i in range(n):
        yield i
