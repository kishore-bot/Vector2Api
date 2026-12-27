"""`@guard` (may this call go on) and `@around` (before and after it). Each is a
typed class, named by `guards=` and `around=` of `App`, `Feature` or `@unit`.
The engine reads them once, when the app is made."""

import logging
import weakref
from dataclasses import dataclass

from vector2._engine import Caller

# Every method that is marked, to say which one an app did not take.
_marked = weakref.WeakSet()


@dataclass(frozen=True, slots=True)
class Call:
    """The call that a guard or an around looks at."""

    handler: str
    """`Orders.get`"""
    method: str
    """`GET`"""
    path: str
    """The path of the route, with its `{names}`."""
    caller: Caller | None
    """The verified caller. None on a public route without one."""


def on_error(*errors: type[Exception], status: int | None = None):
    """Marks a method of a `@unit` or `@service` that answers these errors:

        @service
        class Faults:
            alerts: Alerts

            @on_error(PaymentDown)
            async def payment(self, error: PaymentDown, call: Call, log: Inject[Audit]) -> VectorError:
                return Unavailable("Paying does not work right now.", headers={"Retry-After": "30"})

    After `self` comes the error; then by type `Call`, `Caller | None` or
    `Inject[...]`. It gives back a `VectorError`, or with `status=` a dataclass
    of your own. A service is part of the app when `App(..., provide=[Faults])`
    or a `Feature` names it. In a feature it counts for the routes of that
    feature, else for all.
    """

    def mark(method):
        method.__vector_on_error__ = (errors, status)
        _marked.add(method)
        return method

    return mark


def _forgotten(modules, taken):
    """Says which `@on_error` methods of these modules are not part of the app.
    `taken` are the names of those that are."""
    for method in list(_marked):
        name = method.__qualname__
        if method.__module__ in modules and "<locals>" not in name and name not in taken:
            owner = name.partition(".")[0]
            logging.getLogger("vector2").warning(
                "%s is marked @on_error, but %s is not part of this app: name it in App(..., provide=[%s]) "
                "or in its Feature.", name, owner, owner)


def guard[T](cls: type[T], /) -> type[T]:
    """Marks a class that says whether a call may go on:

        @guard
        class OfficeHours:
            clock: Clock

            async def allow(self, call: Call) -> bool: ...

    Only `True` lets the call pass. `False` is a 403; raise one of the errors of
    `vector2.errors` to say something else. Any other error is logged and counts
    as a no. It runs after the token, the roles and the limits, and before
    anything is made for the request. It reads data, and never writes.
    """
    setattr(cls, "__vector_guard__", True)
    return cls


def around[T](cls: type[T], /) -> type[T]:
    """Marks a class that runs before and after a handler:

        @around
        class Timing:
            async def around(self, call: Call) -> AsyncIterator[None]:
                ...  # before
                yield
                ...  # after

    It runs inside the transaction of a command, after the rules. An error of the
    handler comes out of the `yield`; it is raised again even if this code keeps
    it, so a failed call is never committed.
    """
    setattr(cls, "__vector_around__", True)
    return cls
