"""The clock of a test. It runs on; a test only moves it. Time limits and waiting
stay real."""

from datetime import UTC, datetime, timedelta

from vector2 import _engine


class MovedClock:
    """`client.clock`."""

    def now(self) -> datetime:
        return datetime.fromtimestamp(_engine.time_micros() / 1_000_000, UTC)

    def move(self, *, days: float = 0, hours: float = 0, minutes: float = 0, seconds: float = 0):
        """Moves the clock forward, or back with numbers below 0."""
        by = timedelta(days=days, hours=hours, minutes=minutes, seconds=seconds)
        self._offset(_engine.test_clock_offset() + by // timedelta(microseconds=1))

    def set(self, moment: datetime):
        """The clock shows `moment` now, and runs on from there."""
        if moment.tzinfo is None:
            raise TypeError("client.clock.set needs a time zone, such as datetime(2030, 1, 1, tzinfo=UTC)")
        real = _engine.time_micros() - _engine.test_clock_offset()
        since = moment - datetime(1970, 1, 1, tzinfo=UTC)
        self._offset(since // timedelta(microseconds=1) - real)

    def _offset(self, microseconds: int):
        if not _engine.test_clock(microseconds):
            raise RuntimeError("the clock moves only inside `async with Client(app) as client:`")
