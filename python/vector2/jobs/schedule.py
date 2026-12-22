"""Calendar and interval schedules evaluated from the PostgreSQL clock."""

import math
import re
from calendar import monthrange
from datetime import UTC, date, datetime, time, timedelta
from hashlib import sha256
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

from vector2.runtime.scope import seconds

_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)
_DAY = timedelta(days=1)
_MONTHS = dict(zip("jan feb mar apr may jun jul aug sep oct nov dec".split(), range(1, 13)))
_WEEKDAYS = dict(zip("sun mon tue wed thu fri sat".split(), range(7)))


def _field(text, first, last, names=None):
    def number(word):
        if names and word in names:
            return names[word]
        if not re.fullmatch(r"[0-9]{1,2}", word):
            raise ValueError(f"Cron needs a number or name in the range {first} to {last}")
        return int(word)

    values = set()
    for part in text.split(","):
        group, slash, stride = part.partition("/")
        if slash and not re.fullmatch(r"[0-9]{1,2}", stride):
            raise ValueError("Cron steps need a positive integer")
        step = int(stride) if slash else 1
        if not 1 <= step <= last - first + 1:
            raise ValueError("Cron needs a positive step within the field range")
        if group == "*":
            low, high = first, last
        elif "-" in group:
            low, high = map(number, group.split("-", 1))
        else:
            low = number(group)
            high = last if slash else low
        if not first <= low <= high <= last:
            raise ValueError(f"Cron needs an ordered range between {first} and {last}")
        values.update(range(low, high + 1, step))
    return tuple(sorted(values))


class Schedule:
    """A recurring interval in seconds or a five-field cron schedule."""

    def __init__(self, every=None, cron=None, timezone="UTC"):
        if (every is None) == (cron is None):
            raise ValueError("Specify either every or cron")
        self.every = None
        if every is not None:
            duration = seconds(every)
            if not math.isfinite(duration) or not 0.001 <= duration <= 366 * 86400:
                raise ValueError("Set every between 1ms and 366 days")
            self.every = timedelta(seconds=duration)
            self.key = sha256(str(self.every).encode()).hexdigest()
            return

        if not isinstance(cron, str) or len(cron) > 256 or len(fields := cron.lower().split()) != 5:
            raise ValueError("Cron needs five fields: minute, hour, day, month, weekday")
        try:
            self.zone = ZoneInfo(timezone)
        except (TypeError, ValueError, ZoneInfoNotFoundError):
            raise ValueError("Set timezone to a named IANA time zone") from None
        self.minutes = _field(fields[0], 0, 59)
        self.hours = _field(fields[1], 0, 23)
        self.days = _field(fields[2], 1, 31)
        self.months = _field(fields[3], 1, 12, _MONTHS)
        self.weekdays = {weekday % 7 for weekday in _field(fields[4], 0, 7, _WEEKDAYS)}
        self.either_day = not (fields[2].startswith("*") or fields[4].startswith("*"))
        if not self.either_day and self.days[0] > max(monthrange(2024, month)[1] for month in self.months):
            raise ValueError("Cron day does not occur in the selected months")
        self.key = sha256(" ".join((timezone, *fields)).encode()).hexdigest()

    def _matches(self, day):
        if day.month not in self.months:
            return False
        month_day = day.day in self.days
        week_day = day.isoweekday() % 7 in self.weekdays
        return (month_day or week_day) if self.either_day else month_day and week_day

    def next_after(self, now: datetime) -> datetime:
        """Return the first UTC occurrence strictly after the supplied instant."""
        now = now.astimezone(UTC)
        if self.every is not None:
            return _EPOCH + ((now - _EPOCH) // self.every + 1) * self.every
        # A repeated wall minute has two distinct UTC instants. A skipped wall
        # minute fails the UTC-to-wall round trip in both folds.
        day = now.astimezone(self.zone).date() - _DAY
        last = day + timedelta(days=366 * 9)
        best = None
        while day <= last:
            # Time zone offsets have an absolute bound of 24 hours.
            if best is not None and datetime.combine(day, time(), UTC) - _DAY >= best:
                return best
            if self._matches(day):
                best = self._next_on(day, now, best)
            day += _DAY
        if best is not None:
            return best
        raise ValueError("Cron has no occurrence in the next nine years")

    def _next_on(self, day: date, now: datetime, best: datetime | None) -> datetime | None:
        for hour in self.hours:
            for minute in self.minutes:
                wall = datetime.combine(day, time(hour, minute))
                for fold in (0, 1):
                    candidate = wall.replace(tzinfo=self.zone, fold=fold).astimezone(UTC)
                    if now < candidate and (best is None or candidate < best):
                        if candidate.astimezone(self.zone).replace(tzinfo=None) == wall:
                            best = candidate
        return best
