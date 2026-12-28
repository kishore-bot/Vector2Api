"""Python values as cells of the engine (stage3.md, corrections 1 and 3).

A Datum is the cell of its kind: None is NULL, bool, int, float and text are
themselves, bytes are BYTES. A date, a time of day, a UUID and a decimal travel as text. A
datetime is ("time", microseconds since 1970, UTC), a timedelta ("span", microseconds). Every list and every record is a tagged
LIST: ("list", item0, item1, ...), at every depth, so that a list of the user such
as ["time", 5] is never read as a time."""

import dataclasses
import datetime
import decimal
import enum
import functools
import uuid
from typing import Any

_EPOCH = datetime.datetime(1970, 1, 1, tzinfo=datetime.UTC)
_MICRO = datetime.timedelta(microseconds=1)
_INT_MIN, _INT_MAX = -(2**63), 2**63 - 1


def micros(moment: datetime.datetime) -> int:
    """Microseconds since 1970 (UTC). A moment without a zone is refused: it would be read as local time."""
    if moment.tzinfo is None:
        raise TypeError("a datetime needs a time zone, such as datetime.now(UTC)")
    return (moment - _EPOCH) // _MICRO


def datum(value: object) -> Any:
    """One constant of a plan as a cell. A constant list is ("list", items...)."""
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    if isinstance(value, int):
        if not _INT_MIN <= value <= _INT_MAX:
            raise TypeError(f"{value} is too big for a database integer")
        return value
    if isinstance(value, float | str | bytes):
        return value
    if isinstance(value, datetime.datetime):
        return ("time", micros(value))
    if isinstance(value, datetime.date):
        return value.isoformat()
    if isinstance(value, datetime.time):
        if value.tzinfo is not None:
            raise TypeError("a time of day has no time zone. Write time(14, 30) without tzinfo")
        return value.isoformat()
    if isinstance(value, datetime.timedelta):
        micro = value // _MICRO
        if not _INT_MIN <= micro <= _INT_MAX:
            raise TypeError("a timedelta here is at most 106751991 days, in either direction")
        return ("span", micro)
    if isinstance(value, decimal.Decimal):
        # Without an exponent: str(Decimal("1E+3")) is not a number to a database.
        return format(value, "f")
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, enum.Enum):
        return datum(value.value)
    if isinstance(value, list | tuple):
        return ("list", *(datum(item) for item in value))
    if isinstance(value, set | frozenset):
        return ("list", *(datum(item) for item in in_order(value)))
    raise TypeError(f"{type(value).__name__} cannot be a value of a plan. Use a number, text, date, bool or None")


def in_order(values: set[Any] | frozenset[Any]) -> list[Any]:
    """The values of a set, always in one order. An enum is ordered by its value."""
    return sorted(values, key=lambda one: one.value if isinstance(one, enum.Enum) else one)


@functools.cache
def _names(cls: type) -> tuple[str, ...]:
    return tuple(found.name for found in dataclasses.fields(cls))


def argument(value: object) -> Any:
    """A value of the request as a cell. A record is ("list", its fields in order) and a
    list is ("list", its items); both at every depth."""
    # The usual kinds first. Only the exact types: a subclass, such as an enum, goes the long way.
    kind = type(value)
    if kind is str or value is None or kind is bool or kind is float or kind is bytes:
        return value
    if kind is int and _INT_MIN <= value <= _INT_MAX:
        return value
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return ("list", *(argument(getattr(value, name)) for name in _names(kind)))
    if isinstance(value, list | tuple):
        return ("list", *(argument(item) for item in value))
    if isinstance(value, set | frozenset):
        return ("list", *(argument(item) for item in in_order(value)))
    return datum(value)
