"""The clock of the app. Ask for it by type and read the time from it: then a test
can move it with `client.clock`.

    @unit
    class Orders:
        clock: Clock

        @command
        async def place(self, order: str) -> None:
            made = self.clock.now()
"""

from datetime import UTC, date, datetime

from vector2 import _engine, declare

__all__ = ["Clock"]


@declare.provider
class Clock:
    """The time in UTC. In a test it is the time of the test."""

    def now(self) -> datetime:
        return datetime.fromtimestamp(_engine.time_micros() / 1_000_000, UTC)

    def today(self) -> date:
        return self.now().date()
