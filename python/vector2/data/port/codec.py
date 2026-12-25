"""Values in the form each database stores them, and back again.

`style` is "sqlite", "mysql", "mongo" or "neo4j". Times are kept as timezone-aware
datetimes in the program.

- SQLite keeps a time as text in UTC with a fixed width, `2026-12-24T10:00:00.000000Z`,
  so text order is time order. Rows that 0.2.0 wrote with an offset (`+00:00`)
  still read back, but they do not compare or sort with the new rows.
- MySQL keeps UTC without an offset.
- MongoDB keeps a UTC datetime with milliseconds only. Microseconds are cut off
  (rounded down) on write and in filters alike, so equality on the same value
  still matches. The row that `add` returns shows the cut value.
- SQLite keeps a decimal as canonical text (`12.5`, `100`). Comparisons and ORDER BY use
  `sort_key`, a fixed-width text form that sorts as the number does, through the function
  `vector2_sort` registered on every connection. Rows that 0.2.0 wrote as text (`12.50`)
  match too.
- Neo4j keeps a time as fixed-width UTC text. A decimal is stored as canonical text, and a
  hidden property holds its `sort_key` for comparisons and ORDER BY.
- MongoDB keeps a decimal as Decimal128 (at most 34 digits) and sorts correctly.
- Decimals on SQLite and Neo4j: at most 34 significant digits, exponents from -999 to 999.
"""

import dataclasses
import json
import typing
import uuid
from datetime import UTC, date, datetime, time
from decimal import Context, Decimal
from enum import Enum
from typing import Any

from vector2.core.errors import DatabaseError, Invalid
from vector2.core.types import FieldShape, shape_of
from vector2.data.model import column_type
from vector2.data.select import words_of


def json_default(value: object) -> Any:
    """What JSON may hold: dataclasses, times, UUIDs, decimals and enums."""
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return dataclasses.asdict(value)
    if isinstance(value, datetime | date):
        return value.isoformat()
    if isinstance(value, uuid.UUID | Decimal):
        return str(value)
    if isinstance(value, Enum):
        return value.value
    raise TypeError(f"{type(value).__name__} cannot be stored as JSON")


def _canonical(value: Decimal) -> str:
    """A decimal as text with no exponent and no trailing zeros, exact. Equal numbers give equal text."""
    if not isinstance(value, Decimal):
        value = Decimal(str(value))
    if not value.is_finite():
        raise Invalid("a decimal must be a finite number")
    text = format(value, "f")
    if "." in text:
        text = text.rstrip("0").rstrip(".")
    return "0" if text in ("", "-0") else text


# A decimal sorts as text on SQLite and Neo4j. Every sort key has the same width, so the
# text order is the number order. Negative numbers are complemented, so the bigger
# magnitude sorts first.
SORT_DIGITS = 34
SORT_EXPONENT = 999
_SORT_WIDTH = 1 + 4 + SORT_DIGITS
_COMPLEMENT = str.maketrans("0123456789", "9876543210")


def sort_key(value: Any) -> str:
    """A text form of a decimal whose text order is the order of the numbers. Exact.

    One sign character, a 4-digit exponent and 34 digits: 39 characters for every value.
    Refuses a value with more than 34 significant digits, or an exponent beyond +-999.
    """
    if not isinstance(value, Decimal):
        value = Decimal(str(value))
    if not value.is_finite():
        raise Invalid("a decimal must be a finite number")
    sign, digits, exponent = value.as_tuple()
    if not any(digits):
        return "1" + "0" * (_SORT_WIDTH - 1)
    adjusted = exponent + len(digits) - 1
    coefficient = list(digits)
    while coefficient[-1] == 0:
        coefficient.pop()
    if len(coefficient) > SORT_DIGITS or abs(adjusted) > SORT_EXPONENT:
        raise Invalid(
            f"a decimal sorts on SQLite and Neo4j only with at most {SORT_DIGITS} significant digits "
            f"and an exponent from -{SORT_EXPONENT} to {SORT_EXPONENT}"
        )
    body = "".join(map(str, coefficient)).ljust(SORT_DIGITS, "0")
    if sign:
        return "0" + f"{9999 - (adjusted + 1000):04d}" + body.translate(_COMPLEMENT)
    return "2" + f"{adjusted + 1000:04d}" + body


# Decimal sums are exact: this many digits is more than two 34-digit values with far-apart exponents need.
_EXACT = Context(prec=2200)


def exact_move(current: Any, by: Any, up: bool) -> Any:
    """The value after a change, computed exactly. A decimal is never turned into a float."""
    if not isinstance(current, Decimal) and not isinstance(by, Decimal):
        return current + by if up else current - by
    amount = Decimal(str(by)) if isinstance(current, Decimal) else by
    return _EXACT.add(current, amount) if up else _EXACT.subtract(current, amount)


def sort_text(text: str | None) -> str | None:
    """The SQLite function `vector2_sort`: the sort key of a stored decimal text."""
    return None if text is None else sort_key(Decimal(text))


class _Sum:
    """The SQLite aggregate `vector2_sum`: exact, over decimal texts."""

    def __init__(self) -> None:
        self.total: Decimal | None = None

    def step(self, text: str | None) -> None:
        if text is not None:
            self.total = _EXACT.add(self.total or Decimal(0), Decimal(text))

    def finalize(self) -> str | None:
        return None if self.total is None else _canonical(self.total)


class _Pick:
    def __init__(self) -> None:
        self.best: Decimal | None = None

    def step(self, text: str | None) -> None:
        if text is not None and (self.best is None or self.better(Decimal(text))):
            self.best = Decimal(text)

    def finalize(self) -> str | None:
        return None if self.best is None else _canonical(self.best)


class _Min(_Pick):
    def better(self, value: Decimal) -> bool:
        return value < self.best


class _Max(_Pick):
    def better(self, value: Decimal) -> bool:
        return value > self.best


def search_text(text: str | None, words: str) -> bool:
    """The SQLite function `vector2_search`: every word is in the text. It reads each row."""
    return text is not None and set(words.split()) <= set(words_of(text))


def rank_text(text: str | None, words: str) -> int:
    """The SQLite function `vector2_rank`: how often the words are in the text."""
    wanted = set(words.split())
    return 0 if text is None else sum(word in wanted for word in words_of(text))


SQLITE_AGGREGATES = {"vector2_sum": _Sum, "vector2_min": _Min, "vector2_max": _Max}


def _decimal128(value: Decimal) -> Any:
    """A Decimal128, which MongoDB sorts and compares as a number. Refuses more than 34 digits."""
    from bson.decimal128 import Decimal128

    text = _canonical(value)
    if len(text.lstrip("-").replace(".", "").lstrip("0")) > 34:
        raise Invalid("a decimal may have at most 34 digits in MongoDB")
    try:
        return Decimal128(Decimal(text))
    except ArithmeticError, ValueError:
        raise Invalid("this decimal is out of range for MongoDB") from None


def to_sql(sql_type: str, value: Any, style: str) -> Any:
    """The value of one column, ready for the driver."""
    if value is None:
        return None
    if sql_type == "jsonb":
        text = json.dumps(value, default=json_default, separators=(",", ":"))
        return json.loads(text) if style == "mongo" else text
    if sql_type == "timestamptz":
        if not isinstance(value, datetime) or value.tzinfo is None:
            raise Invalid("a time needs a time zone, such as datetime.now(UTC)")
        utc = value.astimezone(UTC)
        if style == "mysql":
            return utc.replace(tzinfo=None)
        if style == "mongo":
            return utc.replace(microsecond=utc.microsecond // 1000 * 1000)
        if style == "neo4j":
            # Fixed UTC text with microseconds: it sorts in time order and reads back exactly.
            return utc.isoformat(timespec="microseconds")
        return f"{utc:%Y-%m-%dT%H:%M:%S}.{utc.microsecond:06d}Z"
    if sql_type == "date":
        if style in ("sqlite", "neo4j"):
            return value.isoformat()
        if style == "mongo":
            return datetime.combine(value, time(), tzinfo=UTC)
        return value
    if sql_type == "uuid":
        return str(value)
    if sql_type == "numeric":
        if style == "mysql":
            # DECIMAL(38,10): more digits would be rounded by the server without an error.
            text = _canonical(value)
            whole, _, fraction = text.lstrip("-").partition(".")
            if len(fraction) > 10 or len(whole.lstrip("0")) > 28:
                raise Invalid(
                    "MySQL keeps 10 decimal places and 28 whole digits, so this decimal does not fit"
                )
            return Decimal(text)
        if style == "mongo":
            return _decimal128(value)
        if style in ("sqlite", "neo4j"):
            sort_key(
                value
            )  # refuses what cannot sort there, before anything is written
        return _canonical(value)
    return value


def plain(value: Any, style: str) -> Any:
    """A value that a t-string gives, which has no column type."""
    if isinstance(value, datetime):
        return to_sql("timestamptz", value, style)
    if isinstance(value, date):
        return to_sql("date", value, style)
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, Decimal):
        return to_sql("numeric", value, style)
    if isinstance(value, list | dict | tuple):
        return to_sql("jsonb", value, style)
    return value


def from_sql(sql_type: str, value: Any) -> Any:
    """The program's value of one column. JSON comes back as plain lists and dicts."""
    if value is None:
        return None
    match sql_type:
        case "boolean":
            return bool(value)
        case "bigint":
            return int(value)
        case "double precision":
            return float(value)
        case "text":
            return str(value)
        case "date":
            if isinstance(value, datetime):
                return value.date()
            if isinstance(value, date):
                return value
            return date.fromisoformat(str(value)[:10])
        case "timestamptz":
            if isinstance(value, str):
                value = datetime.fromisoformat(value)
            if value.tzinfo is None:
                value = value.replace(tzinfo=UTC)
            return value
        case "uuid":
            return value if isinstance(value, uuid.UUID) else uuid.UUID(str(value))
        case "numeric":
            if isinstance(value, Decimal):
                return value
            if hasattr(value, "to_decimal"):
                return value.to_decimal()
            return Decimal(str(value))
        case "jsonb":
            return json.loads(value) if isinstance(value, str | bytes) else value
    return value


def from_column(cls: type, name: str, sql_type: str, value: Any) -> Any:
    """One column of a row read from the database, as the model field wants it.
    A JSON field that is a dataclass comes back as that dataclass, as on PostgreSQL."""
    found = from_sql(sql_type, value)
    if sql_type == "jsonb" and found is not None:
        return rebuild(_hints(cls).get(name), found)
    return found


def fields_of(cls: type) -> dict[str, FieldShape]:
    """The fields of a class for `db.sql`. Another class than a dataclass or a Model is refused."""
    if cls not in _FIELDS:
        if not isinstance(cls, type) or not dataclasses.is_dataclass(cls):
            raise TypeError(f"{cls!r} is not a dataclass")
        _FIELDS[cls] = {field.name: field for field in shape_of(cls, cls.__name__).fields}
    return _FIELDS[cls]


_FIELDS: dict[type, dict[str, FieldShape]] = {}


def into_class(cls: type, fields: dict[str, FieldShape], row: dict[str, Any]) -> Any:
    """An object of `cls` from the columns of a handwritten statement, with the rules of PostgreSQL's reader."""
    values = {}
    for name, value in row.items():
        if name not in fields:
            raise DatabaseError(f"column {name}: the class has no such field, or the column is there twice")
        shape = fields[name].shape
        if value is None and not shape.nullable:
            raise DatabaseError(f"column {name}: is NULL, but the field has no `| None`")
        try:
            found = from_column(cls, name, column_type(shape), value)
        except (ArithmeticError, TypeError, ValueError):
            found = _WRONG
        if shape.kind == "choice" and value is not None:
            found = shape.build.get(found, _WRONG)
        if found is _WRONG:
            raise DatabaseError(f"column {name}: has another type than the field. Use a cast in the SQL")
        values[name] = found
    for name, field in fields.items():
        if field.required and name not in values:
            raise DatabaseError(f"column {name}: the class needs it, but it was not selected")
    return cls(**values)


_WRONG = object()


def rebuild(hint: Any, value: Any) -> Any:
    """Turns JSON dicts and lists back into the dataclasses that the hint names."""
    if value is None or hint is None:
        return value
    args = typing.get_args(hint)
    origin = typing.get_origin(hint)
    if origin is typing.Union or (
        origin is None and type(hint).__name__ == "UnionType"
    ):
        for option in args:
            if option is not type(None):
                return rebuild(option, value)
    if origin is list and isinstance(value, list) and args:
        return [rebuild(args[0], item) for item in value]
    if dataclasses.is_dataclass(hint) and isinstance(value, dict):
        fields = _hints(hint)
        return hint(
            **{name: rebuild(fields.get(name), item) for name, item in value.items()}
        )
    return value


_HINTS: dict[type, dict[str, Any]] = {}


def _hints(cls: type | None) -> dict[str, Any]:
    if cls is None:
        return {}
    if cls not in _HINTS:
        _HINTS[cls] = typing.get_type_hints(cls)
    return _HINTS[cls]
