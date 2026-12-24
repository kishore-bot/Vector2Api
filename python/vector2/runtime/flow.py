"""Values over time: `Flow` and `Channel`. Values already there: `Seq`."""

import asyncio
import inspect
import logging
from collections import deque
from collections.abc import AsyncGenerator, AsyncIterable, AsyncIterator, Callable, Iterable, Iterator
from contextlib import aclosing
from itertools import islice
from types import GeneratorType
from typing import Any

from vector2.runtime.scope import scope

# Most items that `collect` takes when no limit is given.
MAX_COLLECT = 10_000


# What a step of `Flow._each` does with the item.
_CHANGE, _KEEP, _LOOK, _FRESH = range(4)


def _waits(result: Any) -> bool:
    """`inspect.isawaitable`, but fast for a plain value."""
    return hasattr(result, "__await__") or (type(result) is GeneratorType and inspect.isawaitable(result))


class ChannelClosed(Exception):
    """Sent to a channel that takes nothing more."""


class Channel[T]:
    """A queue with room for `n` items between tasks. Comes from `channel(n)`.

    A full channel makes the sender wait. `async for` reads until the channel
    is closed and empty. Every item goes to one reader.
    """

    def __init__(self, n: int):
        self._queue: asyncio.Queue[T] = asyncio.Queue(_at_least_one(n))

    async def send(self, item: T) -> None:
        try:
            await self._queue.put(item)
        except asyncio.QueueShutDown:
            raise ChannelClosed("the channel is closed") from None

    def close(self) -> None:
        """No more items. Readers still get what is inside."""
        self._queue.shutdown()

    async def __aenter__(self) -> "Channel[T]":
        return self

    async def __aexit__(self, *_: object) -> None:
        self.close()

    def __aiter__(self) -> "Channel[T]":
        return self

    async def __anext__(self) -> T:
        try:
            return await self._queue.get()
        except asyncio.QueueShutDown:
            raise StopAsyncIteration from None


def channel(n: int) -> Channel[Any]:
    """A bounded queue between tasks, closed at the end of its `with` block:

        async with scope() as s, channel(10) as lines:
            s.start(write(lines))
            async for line in source: await lines.send(line)
    """
    return Channel(n)


class Flow[T]:
    """Values that arrive over time. Nothing runs until somebody reads it.

        ticks = Flow(clock).filter(is_even).map(load).buffer(64)
        async for tick in ticks: ...

    The source is a function that returns an async iterator, such as an async
    generator function. Every reader starts it anew. The source is as slow as
    its reader, and closed when the reader stops.
    """

    def __init__(self, source: Callable[[], AsyncIterable[T]]):
        if not callable(source):
            raise TypeError("a Flow needs a function that returns an async iterator")
        self._source = source
        # Steps that look at one item at a time. One loop runs them all, so a
        # chain of them costs no generator per step.
        self._each: tuple[tuple[int, Callable[..., Any]], ...] = ()

    def __aiter__(self) -> AsyncGenerator[T]:
        return self._read()

    def _with(self, kind: int, act: Callable[..., Any]) -> "Flow[Any]":
        flow: Flow[Any] = Flow(self._source)
        flow._each = (*self._each, (kind, act))
        return flow

    async def _read(self) -> AsyncGenerator[T]:
        items = aiter(self._source())
        try:
            if not self._each:
                async for item in items:
                    yield item
                return
            # A `_FRESH` step has a state, so every reader gets its own.
            steps = [(_KEEP, act()) if kind == _FRESH else (kind, act) for kind, act in self._each]
            async for item in items:
                for kind, act in steps:
                    result = act(item)
                    if _waits(result):
                        result = await result
                    if kind == _CHANGE:
                        item = result
                    elif kind == _KEEP and not result:
                        break
                else:
                    yield item
        finally:
            if close := getattr(items, "aclose", None):
                await close()

    def _then[R](self, step: Callable[[AsyncGenerator[T]], AsyncGenerator[R]]) -> "Flow[R]":
        async def read() -> AsyncGenerator[R]:
            async with aclosing(self._read()) as items, aclosing(step(items)) as results:
                async for result in results:
                    yield result

        return Flow(read)

    def map[R](self, change: Callable[[T], Any]) -> "Flow[R]":
        """`change` may be async. Then the next item waits for it."""
        return self._with(_CHANGE, change)

    def filter(self, keep: Callable[[T], Any]) -> "Flow[T]":
        return self._with(_KEEP, keep)

    def take(self, n: int) -> "Flow[T]":
        """The first `n` items. Closes the source after them."""
        _not_negative(n)

        async def step(items):
            left = n
            while left:
                left -= 1
                try:
                    item = await anext(items)
                except StopAsyncIteration:
                    return
                yield item

        return self._then(step)

    def buffer(self, n: int) -> "Flow[T]":
        """Reads up to `n` items ahead, in a task of its own."""
        _at_least_one(n)

        async def step(items):
            ahead = Channel(n)

            async def fill():
                async with ahead:
                    async for item in items:
                        await ahead.send(item)

            filling = asyncio.create_task(fill())
            try:
                async for item in ahead:
                    yield item
                await filling
            finally:
                # The source must have stopped before it gets closed.
                filling.cancel()
                await _ended(filling)

        return self._then(step)

    async def collect(self, limit: int = MAX_COLLECT) -> list[T]:
        """All items. For a flow that ends: more than `limit` is an error."""
        found: list[T] = []
        async with aclosing(self._read()) as items:
            async for item in items:
                if len(found) == limit:
                    raise ValueError(f"the flow has more than {limit} items. Use take({limit}).")
                found.append(item)
        return found

    def on_each(self, act: Callable[[T], Any]) -> "Flow[T]":
        """Runs `act` for every item and passes the item on. `act` may be async."""
        return self._with(_LOOK, act)

    def distinct(self, key: Callable[[T], Any] | None = None) -> "Flow[T]":
        """Drops an item equal to the one before it (Kotlin `distinctUntilChanged`).
        `key` picks what is compared. Only neighbours are compared, so memory stays flat."""

        def fresh() -> Callable[[T], bool]:
            last: Any = _MISSING

            def changed(item: T) -> bool:
                nonlocal last
                marked = key(item) if key else item
                if last is not _MISSING and not marked != last:
                    return False
                last = marked
                return True

            return changed

        return self._with(_FRESH, fresh)

    def debounce(self, seconds: float) -> "Flow[T]":
        """Emits an item once no newer item came for `seconds`. When the source ends,
        the last waiting item is emitted at once (Kotlin `debounce`)."""
        if not seconds >= 0:
            raise ValueError(f"debounce needs 0 or more seconds, not {seconds!r}")

        async def step(items):
            fetch: asyncio.Future | None = None
            waiting: Any = _MISSING
            try:
                while True:
                    if fetch is None:
                        fetch = asyncio.ensure_future(_next_or_end(items))
                    if waiting is _MISSING:
                        item = await fetch
                        fetch = None
                        if item is _END:
                            return
                        waiting = item
                        continue
                    done, _ = await asyncio.wait({fetch}, timeout=seconds)
                    if fetch in done:
                        item = fetch.result()
                        fetch = None
                        if item is _END:
                            yield waiting
                            return
                        waiting = item  # a newer item replaces the waiting one
                    else:
                        yield waiting
                        waiting = _MISSING
            finally:
                if fetch is not None:
                    fetch.cancel()
                    await _ended(fetch)

        return self._then(step)

    def flat_map_latest[R](self, change: Callable[[T], Any]) -> "Flow[R]":
        """For each item, reads the flow `change(item)` returns. A newer item cancels
        the flow of the older one (Kotlin `flatMapLatest`). Ends when the source and the
        last inner flow have ended."""

        async def step(items):
            out: Channel[Any] = Channel(_FANOUT)
            current: asyncio.Task | None = None

            async def forward(inner):
                async for result in inner:
                    await out.send(result)

            async def upstream() -> None:
                nonlocal current
                async for item in items:
                    if current is not None:
                        current.cancel()
                        await _ended(current)
                    current = s.start(forward(_as_flow(change(item))))._task
                if current is not None:
                    await asyncio.wait([current])
                out.close()

            async with scope() as s:
                s.start(upstream())
                async for result in out:
                    yield result

        return self._then(step)

    def catch[R](self, handle: Callable[[Exception], Any]) -> "Flow[T | R]":
        """When the source fails with an Exception, `handle(error)` returns the items to
        emit instead: a Flow, an async iterable or a list. Cancellation is never caught.
        The error is logged, and `handle` must return something, so nothing is dropped
        silently."""

        async def step(items):
            while True:
                try:
                    item = await anext(items)
                except StopAsyncIteration:
                    return
                except Exception as error:
                    _log.warning("flow failed, handled by catch(): %r", error)
                    replacement = handle(error)
                    if replacement is None:
                        raise TypeError("catch() must return items, an empty list to stop") from error
                    async for result in _as_flow(replacement):
                        yield result
                    return
                yield item

        return self._then(step)

    def retry(
        self,
        times: int,
        when: Callable[[Exception], bool] | None = None,
        wait: float | Callable[[int], float] = 0.0,
    ) -> "Flow[T]":
        """When the source fails with an Exception, reads it again from the start, up to
        `times` times. `when(error)` may refuse a retry. `wait` is seconds, or a function
        of the attempt number (1, 2, ...). Items already emitted are not sent again.
        Cancellation is never retried."""
        _not_negative(times)

        async def read():
            attempt = 0
            while True:
                items = aiter(self._source())
                try:
                    while True:
                        try:
                            item = await anext(items)
                        except StopAsyncIteration:
                            return
                        yield item
                except Exception as error:
                    if attempt >= times or (when is not None and not when(error)):
                        raise
                    attempt += 1
                    delay = wait(attempt) if callable(wait) else wait
                    _log.warning("flow failed, retry %d of %d in %ss: %r", attempt, times, delay, error)
                    await asyncio.sleep(delay)
                finally:
                    if close := getattr(items, "aclose", None):
                        await close()

        return Flow(read)

    def combine[U, R](self, other: "Flow[U]", *, fn: Callable[[T, U], Any]) -> "Flow[R]":
        """Emits `fn(latest_self, latest_other)` whenever either side emits, once both
        have emitted. Ends when both have ended (Kotlin `combine`)."""

        async def read():
            latest: list[Any] = [_MISSING, _MISSING]
            async for index, item in _tagged([self, other]):
                if item is _DONE:
                    continue
                latest[index] = item
                if _MISSING not in latest:
                    result = fn(latest[0], latest[1])
                    yield await result if inspect.isawaitable(result) else result

        return Flow(read)

    def zip[U](self, other: "Flow[U]", *, fn: Callable[[T, U], Any] | None = None) -> "Flow[Any]":
        """Pairs the nth item of each side. Ends as soon as no pair can ever be made
        again (Kotlin `zip`). Without `fn`, emits tuples."""

        async def read():
            waiting: list[deque[Any]] = [deque(), deque()]
            ended = [False, False]
            async for index, item in _tagged([self, other]):
                if item is _DONE:
                    ended[index] = True
                    if not waiting[index] or (ended[1 - index] and not waiting[1 - index]):
                        return
                    continue
                waiting[index].append(item)
                while waiting[0] and waiting[1]:
                    pair = (waiting[0].popleft(), waiting[1].popleft())
                    result = fn(*pair) if fn else pair
                    yield await result if inspect.isawaitable(result) else result

        return Flow(read)

    def merge[U](self, other: "Flow[U]") -> "Flow[T | U]":
        """Items of both sides as they come. Ends when both have ended (Kotlin `merge`)."""

        async def read():
            async for _, item in _tagged([self, other]):
                if item is not _DONE:
                    yield item

        return Flow(read)

    def share(self, owner: Any, **options: Any) -> Any:
        """A `SharedFlow` fed by this flow inside `owner` (a scope). Options as in `share`
        of `vector2.runtime.flow_shared`."""
        from vector2.runtime.flow_shared import share

        return share(self, owner, **options)

    def state(self, owner: Any, initial: Any) -> Any:
        """A `StateFlow` fed by this flow inside `owner` (a scope)."""
        from vector2.runtime.flow_shared import state

        return state(self, owner, initial)


_MISSING = object()
_END = object()
_DONE = object()
# Items each side of a combine, merge, zip or flat_map_latest may hold ahead of the reader.
_FANOUT = 64
_log = logging.getLogger("vector2.flow")


async def _next_or_end(items: AsyncIterator[Any]) -> Any:
    try:
        return await anext(items)
    except StopAsyncIteration:
        return _END


async def _from_iterable(values: Iterable[Any]) -> AsyncGenerator[Any]:
    for value in values:
        yield value


def _as_flow(value: Any) -> AsyncIterable[Any]:
    """A Flow, an async iterable, or a list of items, as an async iterable."""
    if hasattr(value, "__aiter__"):
        return value
    if isinstance(value, Iterable) and not isinstance(value, str | bytes):
        return _from_iterable(value)
    raise TypeError(f"expected a Flow, an async iterable or a list, not {type(value).__name__}")


async def _tagged(flows: list[Any]) -> AsyncGenerator[tuple[int, Any]]:
    """Items of several flows as (index, item), in arrival order. Each side ends with
    (index, _DONE). The sources run in one scope: a failure cancels the others."""
    out: Channel[tuple[int, Any]] = Channel(_FANOUT)
    left = len(flows)

    async def pump(index: int, flow: Any) -> None:
        nonlocal left
        try:
            async with aclosing(flow._read()) as items:
                async for item in items:
                    await out.send((index, item))
            await out.send((index, _DONE))
        finally:
            left -= 1
            if left == 0:
                out.close()

    async with scope() as s:
        for index, flow in enumerate(flows):
            s.start(pump(index, flow))
        async for pair in out:
            yield pair


class Seq[T]:
    """Steps over values that are already there, one item at a time and without
    lists in between. Comes from `seq(items)`.

        names = seq(orders).filter(is_open).map(name_of).take(10).collect()
    """

    __slots__ = ("_read",)

    def __init__(self, read: Callable[[], Iterator[T]]):
        self._read = read

    def __iter__(self) -> Iterator[T]:
        return self._read()

    def map[R](self, change: Callable[[T], R]) -> "Seq[R]":
        return Seq(lambda: map(change, self))

    def filter(self, keep: Callable[[T], Any]) -> "Seq[T]":
        return Seq(lambda: filter(keep, self))

    def take(self, n: int) -> "Seq[T]":
        _not_negative(n)
        return Seq(lambda: islice(self, n))

    def collect(self) -> list[T]:
        return list(self)


def seq[T](items: Iterable[T]) -> Seq[T]:
    """Lazy steps over a list, a dict, a generator or anything else with items."""
    return Seq(lambda: iter(items))


async def _ended(task: asyncio.Task) -> None:
    """Waits for a task that was cancelled, also when we are cancelled too."""
    cancelled = None
    while not task.done():
        try:
            await asyncio.wait([task])
        except asyncio.CancelledError as e:
            cancelled = e
    if not task.cancelled():
        task.exception()  # seen, so asyncio does not report it as lost
    if cancelled:
        raise cancelled


def _at_least_one(n: int) -> int:
    if type(n) is not int or n < 1:
        raise ValueError(f"the size must be a whole number of 1 or more, not {n!r}")
    return n


def _not_negative(n: int) -> None:
    if type(n) is not int or n < 0:
        raise ValueError(f"the count must be a whole number of 0 or more, not {n!r}")
