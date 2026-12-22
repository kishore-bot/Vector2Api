"""Protects the app from an outside service that is slow or down."""

import asyncio
import random
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager

from vector2.core.errors import Unavailable, VectorError
from vector2.runtime.scope import seconds

# The pause doubles after every failed trial, up to this many seconds.
_LONGEST_PAUSE = 60.0


class Breaker:
    """Stops calling a service that keeps failing, so that requests fail at once
    instead of waiting for it.

        payments = Breaker("payments", timeout="2s", limit=20)

        async with payments.call():
            receipt = await client.pay(order)

    It counts calls in the last `window`. When there were at least `min_calls`
    and the share of failures reaches `failures`, it opens: calls raise
    `Unavailable` (503) without being made. After `pause`, one call goes through
    as a trial. Success closes the breaker, failure makes the next pause longer.

    A failure is any error except a `VectorError`, which is an answer, and a
    cancellation. A call that takes longer than `timeout` fails. `limit` is how
    many calls may run at the same time. More raise `Unavailable` too.
    """

    def __init__(
        self,
        name: str,
        *,
        timeout: str | float = "5s",
        limit: int = 50,
        failures: float = 0.5,
        min_calls: int = 10,
        window: str | float = "10s",
        pause: str | float = "5s",
    ):
        if not 0 < failures <= 1:
            raise ValueError("failures is a share, more than 0 and at most 1")
        if limit < 1 or min_calls < 1:
            raise ValueError("limit and min_calls must be 1 or more")
        self.name = name
        self._timeout = seconds(timeout)
        self._limit = limit
        self._failures = failures
        self._min_calls = min_calls
        # Two halves of the window. The older one is dropped as time goes on.
        self._half = seconds(window) / 2
        self._first_pause = self._pause = seconds(pause)
        self._running = 0
        self._counts = [[0, 0], [0, 0]]
        self._half_ends = 0.0
        self._open_until: float | None = None
        self._trial = False

    @property
    def state(self) -> str:
        """`closed` (calls go through), `open` (none do) or `trial`."""
        if self._open_until is None:
            return "closed"
        if self._trial or asyncio.get_running_loop().time() >= self._open_until:
            return "trial"
        return "open"

    @asynccontextmanager
    async def call(self) -> AsyncIterator[None]:
        """One call to the service."""
        state = self.state
        if state == "open" or self._trial:
            raise Unavailable(f"{self.name} is not available at the moment")
        if self._running >= self._limit:
            raise Unavailable(f"too many calls to {self.name} at the same time")
        trial = self._trial = state == "trial"
        self._running += 1
        failed: bool | None = True
        try:
            async with asyncio.timeout(self._timeout):
                yield
            failed = False
        except VectorError:
            failed = False
            raise
        except asyncio.CancelledError:
            failed = None  # says nothing about the service
            raise
        finally:
            self._running -= 1
            if trial:
                self._trial = False
            self._record(failed, trial)

    def _record(self, failed: bool | None, trial: bool) -> None:
        if failed is None:
            return
        now = asyncio.get_running_loop().time()
        if trial:
            if failed:
                self._pause = min(self._pause * 2, _LONGEST_PAUSE)
                self._open(now)
            else:
                self._pause = self._first_pause
                self._open_until = None
                self._counts = [[0, 0], [0, 0]]
            return
        if self._open_until is not None:
            return  # began before the breaker opened
        if now >= self._half_ends:
            older = self._counts[1] if now < self._half_ends + self._half else [0, 0]
            self._counts = [older, [0, 0]]
            self._half_ends = now + self._half
        self._counts[1][0] += 1
        self._counts[1][1] += failed
        calls = self._counts[0][0] + self._counts[1][0]
        bad = self._counts[0][1] + self._counts[1][1]
        if failed and calls >= self._min_calls and bad >= calls * self._failures:
            self._open(now)

    def _open(self, now: float) -> None:
        # Not all processes should try again at the same moment.
        self._open_until = now + self._pause * random.uniform(0.9, 1.1)
