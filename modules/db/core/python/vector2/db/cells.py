"""Python values as cells of the engine (stage3.md, corrections 1 and 3).

A Datum is the cell of its kind: None is NULL, bool, int, float and text are
themselves, bytes are BYTES. A date, a UUID and a decimal travel as text. A time is
("time", microseconds since 1970, UTC). Every list and every record is a tagged
LIST: ("list", item0, item1, ...), at every depth, so that a list of the user such
as ["time", 5] is never read as a time."""

import dataclasses
import datetime
import decimal
import enum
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
    if isinstance(value, decimal.Decimal):
        # Without an exponent: str(Decimal("1E+3")) is not a number to a database.
        return format(value, "f")
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, enum.Enum):
        return datum(value.value)
    if isinstance(value, list | tuple):
        return ("list", *(datum(item) for item in value))
    raise TypeError(f"{type(value).__name__} cannot be a value of a plan. Use a number, text, date, bool or None")


def argument(value: object) -> Any:
    """A value of the request as a cell. A record is ("list", its fields in order) and a
    list is ("list", its items); both at every depth."""
    if value is None:
        return None
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return ("list", *(argument(getattr(value, found.name)) for found in dataclasses.fields(value)))
    if isinstance(value, list | tuple):
        return ("list", *(argument(item) for item in value))
    return datum(value)
