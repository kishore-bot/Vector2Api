"""The events that an app sends, declared, so that its API description can show
them. They change nothing about how a call is signed or delivered."""

import dataclasses
import re
from collections.abc import Callable

from vector2 import StartupError

_NAME = re.compile(r"[A-Za-z0-9_.-]{1,128}")


def outgoing[T](name: str) -> Callable[[type[T]], type[T]]:
    """Names the event that a dataclass holds:

        @outgoing("order.paid")
        @dataclass
        class OrderPaid:
            order: int

        await self.hooks.send(OrderPaid(7))
    """
    if not isinstance(name, str) or not _NAME.fullmatch(name):
        raise StartupError(f"@outgoing({name!r}): name an event such as order.paid: letters, digits, '.', '_' and '-'")

    def leave(cls: type[T]) -> type[T]:
        if not dataclasses.is_dataclass(cls):
            raise StartupError(f"@outgoing({name!r}) marks a dataclass. Put @dataclass below it on {cls.__name__}")
        cls.__vector_event_name__ = name
        return cls

    return leave


def event_name(event: object) -> str | None:
    """The name of a declared event, of its class or one of its objects."""
    cls = event if isinstance(event, type) else type(event)
    return cls.__dict__.get("__vector_event_name__")


def sends[F: Callable](*events: type) -> Callable[[F], F]:
    """Says that a `@command` sends these events, so that they stand under
    `webhooks` in `/openapi.json`. On a job or a listener it is not read."""
    for event in events:
        if not isinstance(event, type) or event_name(event) is None:
            raise StartupError(f"@sends takes classes marked @outgoing, not {event!r}")

    def leave(fn: F) -> F:
        fn.__vector_sends__ = tuple((event_name(event), event) for event in events)
        return fn

    return leave
