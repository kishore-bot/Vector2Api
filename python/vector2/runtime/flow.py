"""Values over time: `Flow` and `Channel`. Values already there: `Seq`."""

import asyncio
import inspect
from collections.abc import AsyncGenerator, AsyncIterable, Callable, Iterable, Iterator
from contextlib import aclosing
from itertools import islice
from typing import Any

# Most items that `collect` takes when no limit is given.
MAX_COLLECT = 10_000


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

    def __aiter__(self) -> AsyncGenerator[T]:
        return self._read()

    async def _read(self) -> AsyncGenerator[T]:
        items = aiter(self._source())
        try:
            async for item in items:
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

        async def step(items):
            async for item in items:
                result = change(item)
                yield await result if inspect.isawaitable(result) else result

        return self._then(step)

    def filter(self, keep: Callable[[T], Any]) -> "Flow[T]":
        async def step(items):
            async for item in items:
                result = keep(item)
                if await result if inspect.isawaitable(result) else result:
                    yield item

        return self._then(step)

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
