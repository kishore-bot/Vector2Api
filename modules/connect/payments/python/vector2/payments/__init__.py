"""Calls that an agent pays for (x402 version 2, HTTP 402). Declarations only: the
work is done in Rust, by the module `payments`.

    @unit
    class Answers:
        @command(path="/answers")
        @paid("0.01")
        async def create(self, question: Question) -> Answer: ...

A client calls the route as usual. Without payment the answer is 402 with the price;
with a `PAYMENT-SIGNATURE` header the payment is checked and stored, the handler runs,
and then the money is settled. A call of a module, such as a tool of an agent, has no
such header and gets the 402 too.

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


def paid[F: Callable](price: str, *, allow: str | None = None) -> Callable[[F], F]:
    """Charges `price` for one call of a route, in units of the token of `[payments]`
    (`"0.01"`). `allow` also asks a permission of the caller's token."""
    if not isinstance(price, str):
        raise StartupError('@paid takes the price as a text, such as @paid("0.01")')

    def decorate(fn: F) -> F:
        if not inspect.iscoroutinefunction(fn):
            raise StartupError(f"{fn.__qualname__}: a @paid method is `async def`")
        fn.__vector_door__ = ("payments", PaidOptions(price, allow or ""))
        return fn

    return decorate
