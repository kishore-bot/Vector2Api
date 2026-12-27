"""Calls that an agent pays for (x402 version 2, HTTP 402). Declarations only: the
work is done in Rust, by the module `payments`.

    @unit
    class Answers:
        @paid("0.01")
        async def create(self, question: str) -> Answer: ...

A `@paid` method is not a route of its own, so there is no free way to it. A client
calls `POST /paid?call=Answers.create` with the arguments as a JSON object. Without
payment the answer is 402 with the price; with a `PAYMENT-SIGNATURE` header the
payment is checked, stored, the method runs, and then the money is settled.

The settings are `[payments]` of vector.toml. See docs/payments.md.
"""

import inspect
from collections.abc import Callable
from dataclasses import dataclass

from vector2 import StartupError

__all__ = ["paid"]


@dataclass(frozen=True, slots=True)
class PaidOptions:
    """What the module reads at the start. It checks every value there."""

    price: str
    allow: str


def _route_of(member: object, where: str) -> None:
    if hasattr(member, "__vector_operation__"):
        raise StartupError(f"{where}: a @paid method is no route. Remove @query or @command: "
                           "it would give the method away for free.")


class _Paid:
    """Leaves the plain function on the class, with the mark of the module. The check
    for a route runs when the class is finished, so the order of the decorators does
    not matter."""

    def __init__(self, fn: Callable, options: PaidOptions):
        self._fn = fn
        self._options = options

    def __set_name__(self, owner: type, name: str) -> None:
        where = f"{owner.__qualname__}.{name}"
        _route_of(self, where)
        _route_of(self._fn, where)
        self._fn.__vector_work__ = ("payments", self._options)
        setattr(owner, name, self._fn)


def paid[F: Callable](price: str, *, allow: str | None = None) -> Callable[[F], F]:
    """Charges `price` for one call, in units of the token of `[payments]`
    (`"0.01"`). `allow` also asks a permission of the caller's token."""
    if not isinstance(price, str):
        raise StartupError('@paid takes the price as a text, such as @paid("0.01")')

    def decorate(fn: F) -> F:
        if not inspect.iscoroutinefunction(fn):
            raise StartupError(f"{fn.__qualname__}: a @paid method is `async def`")
        _route_of(fn, fn.__qualname__)
        return _Paid(fn, PaidOptions(price, allow or ""))

    return decorate
