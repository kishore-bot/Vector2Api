"""Events that are stored with your data and delivered later.

    @event(durable=True)
    class Paid:
        order: int

    @unit
    class Orders:
        paid: Send[Paid]

        @command
        async def pay(self, order: int) -> None:
            await self.paid(Paid(order))      # stored with the command, or not at all

    @service
    class Receipts:
        @listen
        async def send_receipt(self, paid: Paid) -> None: ...

Every listener gets every event at least once, runs as the tenant of the event in
a transaction of its own, with the permissions of nobody, and retries on its own.
`event_id()` is the same over all tries.

Only declarations live here. The module `events`, in Rust, stores, places,
retries and feeds the live readers; the engine runs the method."""

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, overload

from vector2 import _loop
from vector2.declare import starts_alone
from vector2.events import _live, _send

__all__ = ["event_id", "listen"]

# The engine calls this at every start, when the modules are open.


_loop.on_open.append(_send.reset)
# Not in a command such as `vector2 migrate`, where the tables may not be there.
_loop.on_serve.append(_live.start)


@dataclass(frozen=True, slots=True)
class ListenOptions:
    retries: int = 3
    deadline: str | float = "30s"
    concurrency: int = 1
    aliases: tuple[str, ...] = ()


@overload
def listen[F: Callable[..., Any]](fn: F, /) -> F: ...
@overload
def listen[F: Callable[..., Any]](
    *, retries: int = 3, deadline: str | float = "30s", concurrency: int = 1, aliases: tuple[str, ...] = (),
) -> Callable[[F], F]: ...
def listen(fn=None, /, **options):
    """Marks an `async def` method of a unit or a service with one parameter of an
    `@event(durable=True)` class.

    `retries` (0 to 20): tries after the first one. `deadline`: the longest one
    try may take. `concurrency` (1 to 64): runs at the same time in one worker.
    `aliases`: old names, such as "Orders.mail", so that waiting events still run."""
    declared = ListenOptions(**options)

    def leave(fn):
        fn.__vector_work__ = ("events", declared)
        return starts_alone("@listen", fn)

    return leave if fn is None else leave(fn)


def event_id() -> str:
    """The id of the event that runs here, the same for all listeners and tries."""
    value = _loop.work_id.get()
    name, separator, _ = (value or "").partition(":")
    if not separator:
        raise RuntimeError("call event_id() inside a running @listen method")
    return name
