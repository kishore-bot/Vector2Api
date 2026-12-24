"""`StateFlow`, `SharedFlow`, and `share` / `state` inside a scope: values, listeners,
overflow, close, races, limits and leftovers."""

import asyncio

import pytest

from vector2 import Flow, FlowClosed, SharedFlow, StateFlow, TooManyListeners, scope
from vector2.runtime.flow_shared import _native_fanout


async def settle(rounds: int = 20) -> None:
    for _ in range(rounds):
        await asyncio.sleep(0)


def other_tasks() -> int:
    return len(asyncio.all_tasks()) - 1


async def take(flow, n: int) -> list:
    out = []
    async for item in flow:
        out.append(item)
        if len(out) == n:
            break
    return out


# StateFlow


async def test_a_new_listener_gets_the_current_value_first_then_changes():
    state = StateFlow("home")
    state.value = "cart"
    seen = []

    async def listen():
        async for value in state:
            seen.append(value)

    task = asyncio.create_task(listen())
    await settle()
    state.update(lambda v: v.upper())
    await settle()
    state.value = "pay"
    await settle()
    task.cancel()
    assert seen == ["cart", "CART", "pay"]
    assert state.value == "pay"


async def test_an_equal_value_is_not_sent_again():
    state = StateFlow(1)
    seen = []

    async def listen():
        async for value in state:
            seen.append(value)

    task = asyncio.create_task(listen())
    await settle()
    state.value = 1
    state.value = 1
    state.value = 2
    await settle()
    task.cancel()
    assert seen == [1, 2]


async def test_a_slow_listener_skips_to_the_newest_value():
    state = StateFlow(0)
    fast, slow = [], []

    async def fast_listen():
        async for value in state:
            fast.append(value)

    async def slow_listen():
        async for value in state:
            slow.append(value)
            await asyncio.sleep(0.05)

    tasks = [asyncio.create_task(fast_listen()), asyncio.create_task(slow_listen())]
    await settle()
    for n in range(1, 11):
        state.value = n
        await settle(2)
    await asyncio.sleep(0.2)
    for task in tasks:
        task.cancel()
    await asyncio.gather(*tasks, return_exceptions=True)
    assert fast[-1] == 10 and slow[-1] == 10
    assert len(slow) < 11  # skipped values, no queue grew


async def test_close_ends_listeners_after_their_last_value():
    state = StateFlow("a")
    got = []

    async def listen():
        async for value in state:
            got.append(value)

    task = asyncio.create_task(listen())
    await settle()
    state.value = "b"
    state.close()
    await asyncio.wait_for(task, 1)
    assert got == ["a", "b"]
    with pytest.raises(FlowClosed):
        state.value = "c"
    state.close()  # closing twice is fine


async def test_a_cancelled_listener_is_removed():
    state = StateFlow(0)
    task = asyncio.create_task(take_all(state))
    await settle()
    assert state.listeners == 1
    task.cancel()
    await settle()
    assert state.listeners == 0
    assert other_tasks() == 0


async def take_all(flow):
    async for _ in flow:
        pass


async def test_a_state_flow_takes_only_its_listener_limit():
    state = StateFlow(0, max_listeners=2)
    tasks = [asyncio.create_task(take_all(state)) for _ in range(2)]
    await settle()
    with pytest.raises(TooManyListeners):
        await take(state, 1)
    for task in tasks:
        task.cancel()
    await settle()


async def test_a_listener_error_in_the_reader_leaves_no_listener():
    from contextlib import aclosing

    state = StateFlow(0)
    with pytest.raises(ValueError):
        async with aclosing(aiter(state)) as items:
            async for _ in items:
                raise ValueError("reader failed")
    assert state.listeners == 0


async def test_a_listener_that_leaves_a_loop_is_removed_after_the_next_step():
    # Leaving `async for` without aclose() only closes the listener when Python
    # finalizes the generator (at once in CPython, else later). The count is checked
    # after a few loop steps. Same rule as Flow: see 06-coroutines.
    bus = SharedFlow(buffer=4)

    async def first_only():
        async for _ in bus:
            return

    task = asyncio.create_task(first_only())
    await settle()
    await bus.emit(1)
    await task
    await settle(5)
    assert bus.listeners == 0


# SharedFlow


async def test_every_listener_gets_every_item():
    bus = SharedFlow(buffer=8)
    first, second = [], []

    async def listen(out):
        async for item in bus:
            out.append(item)

    tasks = [asyncio.create_task(listen(first)), asyncio.create_task(listen(second))]
    await settle()
    assert bus.listeners == 2
    for n in range(5):
        await bus.emit(n)
    bus.close()
    await asyncio.wait_for(asyncio.gather(*tasks), 1)
    assert first == second == [0, 1, 2, 3, 4]
    assert bus.listeners == 0


async def test_replay_gives_a_new_listener_the_last_items():
    bus = SharedFlow(replay=2, buffer=4)
    for n in range(4):
        await bus.emit(n)
    assert await take(bus, 2) == [2, 3]


async def test_drop_oldest_keeps_the_newest_and_counts_what_was_lost():
    bus = SharedFlow(buffer=2, overflow="drop_oldest")
    async with bus.subscribe() as sub:
        for n in range(5):
            await bus.emit(n)
        assert sub.missed == 3
        assert [sub._queue.popleft(), sub._queue.popleft()] == [3, 4]


async def test_drop_newest_keeps_the_oldest_and_counts_what_was_lost():
    bus = SharedFlow(buffer=2, overflow="drop_newest")
    async with bus.subscribe() as sub:
        for n in range(5):
            await bus.emit(n)
        assert sub.missed == 3
        assert [sub._queue.popleft(), sub._queue.popleft()] == [0, 1]


async def test_wait_makes_emit_wait_for_the_slowest_listener():
    bus = SharedFlow(buffer=1, overflow="wait")
    async with bus.subscribe() as sub:
        await bus.emit(1)
        assert bus.try_emit(2) is False
        emitting = asyncio.create_task(bus.emit(2))
        await settle()
        assert not emitting.done()
        assert await sub.__anext__() == 1
        await asyncio.wait_for(emitting, 1)
        assert await sub.__anext__() == 2
        assert sub.missed == 0


async def test_try_emit_never_waits_and_reports_the_result():
    bus = SharedFlow(buffer=1)
    assert bus.try_emit("x") is True  # no listeners: nothing to fill
    async with bus.subscribe():
        assert bus.try_emit("a") is True
        assert bus.try_emit("b") is True  # drop_oldest, still accepted


async def test_close_lets_listeners_finish_what_they_hold():
    bus = SharedFlow(buffer=4)
    async with bus.subscribe() as sub:
        await bus.emit("a")
        await bus.emit("b")
        bus.close()
        assert [item async for item in sub] == ["a", "b"]
    with pytest.raises(FlowClosed):
        await bus.emit("c")
    with pytest.raises(FlowClosed):
        bus.try_emit("c")
    with pytest.raises(FlowClosed):
        async with bus.subscribe():
            pass


async def test_close_wakes_an_emit_that_waits_for_room():
    bus = SharedFlow(buffer=1, overflow="wait")
    async with bus.subscribe():
        await bus.emit(1)
        waiting = asyncio.create_task(bus.emit(2))
        await settle()
        bus.close()
        with pytest.raises(FlowClosed):
            await asyncio.wait_for(waiting, 1)


async def test_a_listener_limit_is_enforced_and_released():
    bus = SharedFlow(max_listeners=2)
    async with bus.subscribe(), bus.subscribe():
        with pytest.raises(TooManyListeners):
            async with bus.subscribe():
                pass
    assert bus.listeners == 0


async def test_the_race_of_emit_and_subscribe_is_deterministic():
    bus = SharedFlow(buffer=10)
    await bus.emit("before")  # nobody listens: lost by design
    task = asyncio.create_task(take(bus, 2))
    await settle()
    await bus.emit("after-1")
    await bus.emit("after-2")
    assert await asyncio.wait_for(task, 1) == ["after-1", "after-2"]


async def test_fast_and_slow_listeners_together_each_get_their_own_limit():
    bus = SharedFlow(buffer=3, overflow="drop_oldest")
    fast_seen, slow_seen = [], []

    async def fast():
        async for item in bus:
            fast_seen.append(item)
            if item == 49:
                return

    async def slow():
        async for item in bus:
            slow_seen.append(item)
            await asyncio.sleep(0.01)
            if item == 49:
                return

    tasks = [asyncio.create_task(fast()), asyncio.create_task(slow())]
    await settle()
    for n in range(50):
        await bus.emit(n)
        await settle(2)
    await asyncio.wait_for(asyncio.gather(*tasks), 2)
    assert fast_seen[-1] == 49
    assert len(slow_seen) < 50  # slow dropped some, but never waited
    assert slow_seen == sorted(slow_seen)


async def test_one_thousand_listeners_all_get_every_item_and_leave_nothing():
    bus = SharedFlow(buffer=4, max_listeners=1000)
    counts = [0] * 1000

    async def listen(index: int):
        async for _ in bus:
            counts[index] += 1
            if counts[index] == 20:
                return

    tasks = [asyncio.create_task(listen(i)) for i in range(1000)]
    await settle(50)
    assert bus.listeners == 1000
    for n in range(20):
        await bus.emit(n)
        await settle(2)
    await asyncio.wait_for(asyncio.gather(*tasks), 5)
    assert counts == [20] * 1000
    await settle(5)  # the listeners that left a loop close on the next step
    assert bus.listeners == 0
    assert other_tasks() == 0


async def test_memory_stays_bounded_with_a_stalled_listener():
    bus = SharedFlow(buffer=16, overflow="drop_oldest")
    async with bus.subscribe() as sub:
        for n in range(100_000):
            bus.try_emit(n)
        assert len(sub._queue) == 16
        assert sub.missed == 100_000 - 16


async def test_a_shared_flow_is_a_flow_too():
    bus = SharedFlow(buffer=8)
    assert isinstance(bus, Flow)
    task = asyncio.create_task(bus.map(lambda n: n * 10).take(2).collect())
    await settle()
    await bus.emit(1)
    await bus.emit(2)
    assert await asyncio.wait_for(task, 1) == [10, 20]


def test_bad_sizes_and_overflow_names_are_refused():
    with pytest.raises(ValueError):
        SharedFlow(buffer=0)
    with pytest.raises(ValueError):
        SharedFlow(replay=-1)
    with pytest.raises(ValueError):
        SharedFlow(overflow="drop_all")
    with pytest.raises(ValueError):
        SharedFlow(max_listeners=0)
    with pytest.raises(ValueError):
        StateFlow(0, max_listeners=0)


# Scope-owned flows


async def test_share_feeds_listeners_and_ends_with_the_scope_body():
    source_ran = []

    async def ticks():
        n = 0
        try:
            while True:
                await asyncio.sleep(0)
                n += 1
                yield n
        finally:
            source_ran.append("closed")

    async with scope() as s:
        shared = Flow(ticks).share(s, buffer=8)
        got = await take(shared, 3)
    assert got == [1, 2, 3]
    assert source_ran == ["closed"]
    assert shared.closed
    assert other_tasks() == 0


async def test_share_passes_a_source_failure_to_the_scope():
    async def broken():
        yield 1
        raise ValueError("feed broke")

    with pytest.raises(ValueError, match="feed broke"):
        async with scope() as s:
            Flow(broken).share(s)
            await asyncio.sleep(1)
    assert other_tasks() == 0


async def test_state_follows_its_source_inside_a_scope():
    async def values():
        for n in (1, 2, 3):
            yield n

    async with scope() as s:
        state = Flow(values).state(s, 0)
        await settle(50)
        assert state.value == 3
    assert state._closed
    assert other_tasks() == 0


async def test_one_flow_per_tenant_never_leaks_items_between_tenants():
    flows = {}

    def for_tenant(tenant: str) -> SharedFlow:
        if tenant not in flows:
            flows[tenant] = SharedFlow(buffer=8, max_listeners=10)
        return flows[tenant]

    seen_a, seen_b = [], []

    async def listen(tenant, out):
        async for item in for_tenant(tenant):
            out.append(item)
            if len(out) == 2:
                return

    tasks = [asyncio.create_task(listen("a", seen_a)), asyncio.create_task(listen("b", seen_b))]
    await settle()
    await for_tenant("a").emit({"tenant": "a", "n": 1})
    await for_tenant("b").emit({"tenant": "b", "n": 1})
    await for_tenant("a").emit({"tenant": "a", "n": 2})
    await for_tenant("b").emit({"tenant": "b", "n": 2})
    await asyncio.wait_for(asyncio.gather(*tasks), 1)
    assert all(item["tenant"] == "a" for item in seen_a)
    assert all(item["tenant"] == "b" for item in seen_b)


# Rules for one listener, one limit, and encoding (no network)


async def test_a_listener_entering_takes_the_replay_at_that_moment():
    # Subscribing and entering are separate steps; the replay is taken on entering.
    bus = SharedFlow(replay=2, buffer=4)
    await bus.emit("a")
    await bus.emit("b")
    sub = bus.subscribe()
    await bus.emit("c")
    async with sub:
        assert [await sub.__anext__(), await sub.__anext__()] == ["b", "c"]


async def test_a_listener_holds_at_most_the_larger_of_replay_and_buffer():
    bus = SharedFlow(replay=3, buffer=1)
    for n in range(3):
        await bus.emit(n)
    assert await take(bus, 3) == [0, 1, 2]


async def test_without_a_stream_nothing_is_encoded_on_emit():
    class Unencodable:
        pass

    bus = SharedFlow(buffer=4)
    bus._fan = _native_fanout(0, 4, "drop_oldest", 10)  # a stream was served once; nobody listens now
    bus.try_emit(Unencodable())  # would raise if the item were encoded
    assert bus.listeners == 0


def test_the_stream_limit_error_is_a_503_overload():
    from vector2 import Overloaded

    assert Overloaded.status == 503 and Overloaded.code == "E_OVERLOAD"
