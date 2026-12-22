"""Public declarations and operations for typed unit events."""

import dataclasses
import inspect
from contextvars import ContextVar
from typing import Protocol, dataclass_transform

from vector2.core.errors import StartupError
from vector2.jobs.api import JobArguments, JobMark, _aliases, _duration
from vector2.runtime.flow import Flow
from vector2.runtime.pulse import _during

EVENT_MARK = "__vector_event__"
LISTEN_MARK = "__vector_listen__"
MAX_DEPTH = 16
_active = ContextVar("vector2_event_context", default=None)


class EventError(JobArguments):
    """An event operation did not meet its declared contract."""

    code = "E_EVENT"


class EventRelay(Protocol):
    """A broker adapter which uses the stable event ID for deduplication."""

    async def send(self, event_id: str, event: object) -> None:
        """Send an event to the broker and wait for its acknowledgement."""
        ...


@dataclasses.dataclass(frozen=True, slots=True)
class ListenMark:
    event: type
    options: JobMark


@dataclass_transform(frozen_default=True)
def event[T](cls: type[T]) -> type[T]:
    """Declare a dataclass whose values can be published as typed events."""
    if (not isinstance(cls, type) or not cls.__name__.isascii()
            or not cls.__name__.isidentifier() or len(cls.__name__) > 128):
        raise StartupError("Use @event on a class with an ASCII name up to 128 characters.")
    try:
        if "__dataclass_fields__" not in vars(cls):
            cls = dataclasses.dataclass(cls, frozen=True)
    except (TypeError, ValueError):
        raise StartupError(f"{cls.__name__}: declare event fields as a dataclass.") from None
    setattr(cls, EVENT_MARK, True)
    return cls


def listen(
    event_type: type, *, retries: int = 3, deadline: str | float = "30s",
    concurrency: int = 1, aliases: tuple[str, ...] = (),
):
    """Declare an async unit method as an independent durable event listener."""
    if not isinstance(event_type, type) or not vars(event_type).get(EVENT_MARK):
        raise StartupError("Pass a class declared with @event to @listen.")
    if type(retries) is not int or not 0 <= retries <= 20:
        raise StartupError("@listen retries must be an integer from 0 to 20.")
    if type(concurrency) is not int or not 1 <= concurrency <= 64:
        raise StartupError("@listen concurrency must be an integer from 1 to 64.")
    try:
        duration = _duration(deadline, 86400)
        if duration <= 0:
            raise ValueError
    except (TypeError, ValueError, OverflowError):
        raise StartupError("Set @listen deadline to a positive duration up to 24h.") from None
    options = JobMark(retries, duration, concurrency, 0, None, None,
                      _aliases(aliases, "listen", prefix="Event."))

    def mark(method):
        if not inspect.iscoroutinefunction(method) or hasattr(method, LISTEN_MARK):
            raise StartupError("Use one @listen on an async instance method with -> None.")
        setattr(method, LISTEN_MARK, ListenMark(event_type, options))
        return method

    return mark


def _context():
    frame = _active.get()
    if frame is None or frame.closed or (frame.handler is not None and frame.handler.closed):
        raise EventError("Use events inside an active unit handler.")
    return frame


async def publish(value: object, *, room: str | None = None) -> str:
    """Publish a declared event and return its stable ID. A room scopes live delivery."""
    frame = _context()
    with _during("event"):
        return await frame.bus.publish(frame, value, room)


def event_id() -> str:
    """Return the stable ID shared by every listener of the current event."""
    if (identifier := _context().identifier) is None:
        raise EventError("Call event_id() inside an event listener.")
    return identifier


def live_events[T](event_type: type[T], *, buffer: int = 16, room: str | None = None) -> Flow[T]:
    """Read local events from the active caller's tenant and the requested room."""
    frame = _context()
    return frame.bus.live(frame, event_type, buffer, room)
