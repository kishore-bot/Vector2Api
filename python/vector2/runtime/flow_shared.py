"""Hot flows: `StateFlow` (a value now and its changes) and `SharedFlow` (one
source, many listeners). Both live in one process.

Every listener has its own bounded queue. Nothing is shared between processes.
A `@stream` listener is served by the Rust fan-out (crates/v2-python/src/fanout.rs).
"""

import asyncio
import weakref
from collections import deque
from collections.abc import Callable
from typing import Any, Literal, Self

from vector2.core.errors import Overloaded, Unavailable
from vector2.runtime.flow import Flow, _at_least_one, _not_negative
from vector2.runtime.scope import scope as scope_type

Overflow = Literal["drop_oldest", "drop_newest", "wait"]
OVERFLOWS = ("drop_oldest", "drop_newest", "wait")
# Most listeners one flow takes (Python and `@stream` together) unless `max_listeners` says otherwise.
MAX_LISTENERS = 1000
# Flows that a `@stream` route has served. `end_streams` ends their listeners when the server drains.
_SERVING: "weakref.WeakSet[Any]" = weakref.WeakSet()


class FlowClosed(Exception):
    """Sent to a flow that is closed, or to an emit that was waiting when it closed."""


class TooManyListeners(RuntimeError):
    """A flow already has `max_listeners` listeners."""


def _check_listeners(n: int) -> int:
    if type(n) is not int or n < 1:
        raise ValueError(f"max_listeners must be a whole number of 1 or more, not {n!r}")
    return n


def _native_fanout(replay: int, buffer: int, overflow: str, max_listeners: int) -> Any:
    """A Rust `Fanout` (see crates/v2-python/src/fanout.rs)."""
    from vector2._native import Fanout

    return Fanout(replay, buffer, overflow, max_listeners)


class Subscription[T]:
    """One listener of a `SharedFlow`. Comes from `flow.subscribe()`.

        async with shared.subscribe() as sub:
            async for item in sub: ...
            print(sub.missed)        # items this listener lost to overflow
    """

    __slots__ = ("_owner", "_queue", "_ready", "_capacity", "missed", "_active", "_stopping")

    def __init__(self, owner: "SharedFlow[T]", capacity: int):
        self._owner = owner
        self._queue: deque[T] = deque()
        self._ready = asyncio.Event()
        self._capacity = capacity
        self.missed = 0
        self._active = False
        self._stopping = False

    async def __aenter__(self) -> Self:
        # The check and the replay copy happen together, with no await in between,
        # so no item can slip between them.
        self._owner._add(self)
        self._active = True
        self._queue.extend(self._owner._replay)
        if self._queue:
            self._ready.set()
        return self

    async def __aexit__(self, *_: object) -> None:
        self._active = False
        self._owner._remove(self)

    def __aiter__(self) -> Self:
        return self

    async def __anext__(self) -> T:
        while True:
            if self._queue:
                item = self._queue.popleft()
                self._owner._moved.set()
                return item
            if self._owner._closed or self._stopping or not self._active:
                raise StopAsyncIteration
            self._ready.clear()
            await self._ready.wait()

    def _offer(self, item: T) -> None:
        """Called by the owner when there is room, or the policy says drop."""
        if len(self._queue) >= self._capacity:
            if self._owner._overflow == "drop_newest":
                self.missed += 1
                return
            self._queue.popleft()  # drop_oldest
            self.missed += 1
        self._queue.append(item)
        self._ready.set()

    def _full(self) -> bool:
        return len(self._queue) >= self._capacity


class SharedFlow[T](Flow[T]):
    """Every listener gets every item. A listener is a `subscribe()` or a plain `async for`.

        bus = SharedFlow(buffer=64, overflow="drop_oldest", max_listeners=100)
        await bus.emit(order)                 # waits only with overflow="wait"
        async for order in bus: ...           # one listener

    - `replay=n`: a new listener first gets the last n items.
    - `buffer=n`: items a listener may hold. A listener holds at most
      max(replay, buffer) items, so the replay always fits.
    - `overflow`: "drop_oldest" (keep the newest), "drop_newest" (keep the
      oldest) or "wait" (emit waits for the slowest listener).
    - `max_listeners` counts Python and `@stream` listeners together.
    - `close()` ends the flow. Listeners get what they hold, then stop.
      Emit after close raises `FlowClosed`.
    """

    def __init__(
        self,
        replay: int = 0,
        buffer: int = 64,
        overflow: Overflow = "drop_oldest",
        max_listeners: int = MAX_LISTENERS,
    ):
        _not_negative(replay)
        _at_least_one(buffer)
        if overflow not in OVERFLOWS:
            raise ValueError(f"overflow must be one of {', '.join(OVERFLOWS)}, not {overflow!r}")
        self._replay: deque[T] = deque(maxlen=replay) if replay else deque()
        self._replay_size = replay
        self._buffer = buffer
        self._capacity = max(replay, buffer)
        self._overflow: Overflow = overflow
        self._max = _check_listeners(max_listeners)
        self._subs: set[Subscription[T]] = set()
        self._closed = False
        self._moved = asyncio.Event()
        # The Rust fan-out for `@stream` listeners, made on first use.
        self._fan: Any = None
        super().__init__(self._collect)

    @property
    def listeners(self) -> int:
        """How many listeners are subscribed now, in Python and in `@stream` responses."""
        return self._count()

    @property
    def closed(self) -> bool:
        return self._closed

    def _count(self) -> int:
        return len(self._subs) + (self._fan.listeners if self._fan is not None else 0)

    def subscribe(self) -> Subscription[T]:
        """A listener, as `async with shared.subscribe() as sub`. It gets the replay first."""
        return Subscription(self, self._capacity)

    def _add(self, sub: Subscription[T]) -> None:
        if self._closed:
            raise FlowClosed("the flow is closed")
        if self._count() >= self._max:
            raise TooManyListeners(f"the flow has {self._max} listeners already")
        self._subs.add(sub)

    def _remove(self, sub: Subscription[T]) -> None:
        self._subs.discard(sub)
        self._moved.set()  # an emit may wait for this listener's room

    async def _collect(self):
        async with self.subscribe() as sub:
            async for item in sub:
                yield item

    def _attach_native(self, sink: Any, events: bool) -> bool:
        """Serves a `@stream` response from the Rust fan-out. False for overflow="wait",
        which stays in Python."""
        if self._overflow == "wait":
            return False
        if self._fan is None:
            self._fan = _native_fanout(self._replay_size, self._buffer, self._overflow, self._max)
            for item in self._replay:  # emitted before the first stream
                self._fan.deliver(self._fan.frame(item))
            if self._closed:
                self._fan.close()
        if self._closed:
            raise FlowClosed("the flow is closed")
        if self._count() >= self._max:
            raise Overloaded(f"the flow has {self._max} listeners already")
        self._fan.attach(sink, events)
        return True

    def try_emit(self, item: T) -> bool:
        """Emits without waiting. False when `overflow="wait"` and a listener is full.

        The item is encoded first (for `@stream` listeners, if any need it). If that
        fails, nothing is delivered. Otherwise it goes to every listener at once."""
        if self._closed:
            raise FlowClosed("the flow is closed")
        if self._overflow == "wait" and any(sub._full() for sub in self._subs):
            return False
        frame = None
        if self._fan is not None and (self._fan.listeners or self._replay_size):
            frame = self._fan.frame(item)
        for sub in tuple(self._subs):
            sub._offer(item)
        if self._replay.maxlen:
            self._replay.append(item)
        if frame is not None:
            self._fan.deliver(frame)
        return True

    async def emit(self, item: T) -> None:
        """Emits the item to every listener. With overflow="wait" it waits for the slowest."""
        while not self.try_emit(item):
            self._moved.clear()
            await self._moved.wait()

    def close(self) -> None:
        """Ends the flow. Listeners get what they hold, then stop. Idempotent."""
        if self._closed:
            return
        self._closed = True
        for sub in self._subs:
            sub._ready.set()
        self._moved.set()
        if self._fan is not None:
            self._fan.close()

    def _end_listeners(self) -> None:
        """Ends the listeners after what they hold. The flow stays open."""
        for sub in tuple(self._subs):
            sub._stopping = True
            sub._ready.set()
        self._moved.set()
        if self._fan is not None:
            self._fan.stop()


class StateFlow[T](Flow[T]):
    """A value that always exists, and its changes.

        page = StateFlow("home")
        page.value = "cart"
        page.update(lambda p: p.upper())
        async for page_name in page:   # first "CART", then each change

    A new listener gets the current value first. Equal values are not sent
    again. A slow listener skips to the newest value (no queue). Every listener
    of one `StateFlow` sees the same values in the same order.
    """

    def __init__(self, initial: T, max_listeners: int = MAX_LISTENERS):
        self._value = initial
        self._version = 0
        self._changed = asyncio.Event()
        self._max = _check_listeners(max_listeners)
        self._listeners = 0
        self._closed = False
        self._stop_epoch = 0
        self._fan: Any = None
        super().__init__(self._collect)

    @property
    def value(self) -> T:
        return self._value

    @value.setter
    def value(self, new: T) -> None:
        if self._closed:
            raise FlowClosed("the state flow is closed")
        if new == self._value:
            return
        # Encode first: if it fails, the value does not change and nobody is told.
        frame = None
        if self._fan is not None and self._fan.listeners:
            frame = self._fan.frame(new)
        self._value = new
        self._version += 1
        old, self._changed = self._changed, asyncio.Event()
        old.set()
        if frame is not None:
            self._fan.deliver(frame)

    def update(self, change: Callable[[T], T]) -> None:
        """`value = change(value)`. Runs without an await, so no other task can interleave."""
        self.value = change(self._value)

    @property
    def listeners(self) -> int:
        """Listeners in Python and in `@stream` responses."""
        return self._count()

    def _count(self) -> int:
        return self._listeners + (self._fan.listeners if self._fan is not None else 0)

    def close(self) -> None:
        """Ends the flow. Listeners get the last value they have not seen, then stop."""
        if self._closed:
            return
        self._closed = True
        old, self._changed = self._changed, asyncio.Event()
        old.set()
        if self._fan is not None:
            self._fan.close()

    def _attach_native(self, sink: Any, events: bool) -> bool:
        """Serves a `@stream` response. The current value goes first, encoded only now."""
        if self._closed:
            raise FlowClosed("the state flow is closed")
        if self._count() >= self._max:
            raise Overloaded(f"the state flow has {self._max} listeners already")
        if self._fan is None:
            self._fan = _native_fanout(0, 1, "drop_oldest", self._max)
        self._fan.attach(sink, events, self._fan.frame(self._value))
        return True

    def _end_listeners(self) -> None:
        """Ends the listeners after the value they hold. The flow stays open."""
        self._stop_epoch += 1
        old, self._changed = self._changed, asyncio.Event()
        old.set()
        if self._fan is not None:
            self._fan.stop()

    async def _collect(self):
        if self._count() >= self._max:
            raise TooManyListeners(f"the state flow has {self._max} listeners already")
        self._listeners += 1
        epoch = self._stop_epoch
        try:
            seen = self._version
            yield self._value
            while True:
                if self._version != seen:
                    seen = self._version
                    yield self._value
                    continue
                if self._closed or self._stop_epoch != epoch:
                    return
                await self._changed.wait()
        finally:
            self._listeners -= 1


def serving(flow: Any) -> None:
    """Called by `@stream` before it reads a flow, so that `end_streams` finds it.
    A flow that has ended has nothing to send: the client gets 503, not a server error."""
    if isinstance(flow, (SharedFlow, StateFlow)):
        if flow._closed:
            raise Unavailable("this stream has ended")
        _SERVING.add(flow)


def attach_native(flow: Any, sink: Any, events: bool) -> bool:
    """True when the Rust fan-out now serves the response (see `_attach_native`)."""
    attach = getattr(flow, "_attach_native", None)
    return attach is not None and attach(sink, events)


def end_streams() -> None:
    """Ends the `@stream` listeners of every flow they serve. Called when the server
    starts to drain: each listener gets what it holds, then the response ends. The
    flows stay open and can serve new listeners."""
    for flow in list(_SERVING):
        flow._end_listeners()


def share[T](
    flow: Flow[T],
    owner: scope_type,
    *,
    replay: int = 0,
    buffer: int = 64,
    overflow: Overflow = "drop_oldest",
    max_listeners: int = MAX_LISTENERS,
) -> SharedFlow[T]:
    """Feeds a `SharedFlow` from `flow`, inside `owner`.

    The source runs as a child of the scope. When the scope's body ends, the
    source is cancelled and the flow closed, so the scope never waits for it.
    If the source fails, the scope fails too.
    """
    shared: SharedFlow[T] = SharedFlow(replay, buffer, overflow, max_listeners)

    async def pump() -> None:
        try:
            async for item in flow:
                await shared.emit(item)
        finally:
            shared.close()

    handle = owner.start(pump())
    owner._closers.append(handle._task.cancel)
    return shared


def state[T](flow: Flow[T], owner: scope_type, initial: T) -> StateFlow[T]:
    """Feeds a `StateFlow` from `flow`, inside `owner`. Same rules as `share`."""
    current: StateFlow[T] = StateFlow(initial)

    async def pump() -> None:
        try:
            async for value in flow:
                current.value = value
        finally:
            current.close()

    handle = owner.start(pump())
    owner._closers.append(handle._task.cancel)
    return current


__all__ = [
    "FlowClosed",
    "StateFlow",
    "SharedFlow",
    "Subscription",
    "TooManyListeners",
    "share",
    "state",
]
