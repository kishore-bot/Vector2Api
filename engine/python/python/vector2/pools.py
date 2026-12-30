"""Slow plain code beside the event loop: `@on(blocking)` for what waits (a file, a
library without `async`), `@on(cpu)` for what calculates. The method stays a normal
`def` and is called with `await`. The threads, their queue and its limit are Rust;
`[pools]` in vector.toml has the numbers.

    @service
    class Reports:
        @on(cpu)
        def render(self, rows: list[Row]) -> bytes: ...

    pdf = await self.reports.render(rows)
"""

from collections.abc import Callable, Coroutine
from dataclasses import dataclass
from typing import Any, Final

from vector2._engine import on_pool


@dataclass(frozen=True, slots=True)
class Pool:
    """A group of threads. The app has two: `blocking` and `cpu`."""

    name: str


blocking: Final = Pool("blocking")
cpu: Final = Pool("cpu")


def on[**P, T](pool: Pool, /) -> Callable[[Callable[P, T]], Callable[P, Coroutine[Any, Any, T]]]:
    """Runs a normal `def` in a thread of the pool. Call it with `await`."""
    return on_pool(pool)
