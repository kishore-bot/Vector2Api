"""A page of rows with the total, for code: `await db.page(select, size=20, after=cursor)`.

    page = await db.page(Select(Order).newest(), size=20, after=cursor)
    page.items, page.next, page.total

`next` goes back in as `after`. The page after it starts behind the last row
that was seen (no offset), so new rows do not shift it. `total` is counted by a
second query, so it can differ by a row from `items` under writes.
"""

import base64
import binascii
import json
import math
import uuid
from dataclasses import dataclass
from datetime import date, datetime
from decimal import Decimal, InvalidOperation
from enum import Enum
from typing import Any

from vector2.core.errors import Invalid
from vector2.data.model import meta_of
from vector2.data.select import Compare, Condition, Select, Sort

MOST_ROWS = 1000
# A cursor comes from the client.
MOST_CURSOR = 4096
_BAD = "this cursor is not one of this page. Start again without it"


@dataclass(frozen=True)
class Page[T]:
    items: list[T]
    # Give it as `after` for the rows that follow. None at the end.
    next: str | None
    total: int


def prepare(select: Select[Any], size: int, after: str | None) -> tuple[Select[Any], list[Sort]]:
    """The query for one page: one row more than asked, behind the cursor."""
    if type(size) is not int or not 1 <= size <= MOST_ROWS:
        raise Invalid(f"size is from 1 to {MOST_ROWS}")
    if select.locking or select.most is not None:
        raise TypeError("db.page takes no .lock() and no .limit(). Say size=")
    if select.ranked():
        raise TypeError("db.page goes on behind a row, which a ranked search has no place for. Leave ranked= out")
    meta = meta_of(select.model)
    sorts = select.all_sorts()
    for sort in sorts:
        about = meta.columns[sort.column.name]
        if about.nullable or about.is_json:
            kind = "can be None" if about.nullable else "is stored as JSON"
            raise TypeError(f"a page cannot be sorted by {sort.column!r}, which {kind}")
    wanted = select.limit(size + 1)
    if after is not None:
        wanted = wanted.where(_behind(sorts, _read(select, sorts, after)))
    return wanted, sorts


def page_of(rows: list[Any], size: int, sorts: list[Sort], total: int) -> Page[Any]:
    cursor = _write(sorts, rows[size - 1]) if len(rows) > size else None
    return Page(items=rows[:size], next=cursor, total=total)


def _behind(sorts: list[Sort], values: list[Any]) -> Condition:
    """The rows after the one with these sort values: the first that differs decides."""
    ways: Condition | None = None
    for i, sort in enumerate(sorts):
        way: Condition = Compare(sort.column, "<" if sort.down else ">", values[i])
        for before, value in zip(sorts[:i], values, strict=False):
            way = Compare(before.column, "=", value) & way
        ways = way if ways is None else ways | way
    return ways


def _write(sorts: list[Sort], row: Any) -> str:
    parts = []
    for sort in sorts:
        value = getattr(row, sort.column.name)
        if isinstance(value, Enum):
            value = value.value
        if isinstance(value, datetime | date):
            value = value.isoformat()
        elif isinstance(value, uuid.UUID | Decimal):
            value = str(value)
        parts.append([sort.column.name, sort.down, value])
    text = base64.urlsafe_b64encode(json.dumps(parts, separators=(",", ":")).encode()).decode()
    if len(text) > MOST_CURSOR:
        raise TypeError("the sort values of a row are too long for a cursor. Sort by shorter fields")
    return text


def _read(select: Select[Any], sorts: list[Sort], after: str) -> list[Any]:
    """The values of a cursor. It is input: anything unexpected is `Invalid`."""
    if not isinstance(after, str) or len(after) > MOST_CURSOR:
        raise Invalid(_BAD)
    meta = meta_of(select.model)
    shapes = {field.name: field.shape for field in meta._read[0]}
    try:
        parts = json.loads(base64.urlsafe_b64decode(after.encode("ascii")))
        if [(name, down) for name, down, _ in parts] != [(s.column.name, s.down) for s in sorts]:
            raise Invalid(_BAD)
        return [_value(shapes[name].kind, shapes[name], value) for name, _, value in parts]
    except (binascii.Error, ValueError, TypeError, KeyError, InvalidOperation, RecursionError) as error:
        raise Invalid(_BAD) from error


def _value(kind: str, shape: Any, value: Any) -> Any:
    match kind:
        case "int" if type(value) is int and -(2**63) <= value < 2**63:
            return value
        case "float" if type(value) in (int, float) and math.isfinite(value):
            return float(value)
        case "bool" if type(value) is bool:
            return value
        case "str" if type(value) is str and "\0" not in value:
            return value
        case "choice" if value in shape.build and type(value) in (str, int):
            return value
        case "uuid" if type(value) is str:
            return uuid.UUID(value)
        case "date" if type(value) is str:
            return date.fromisoformat(value)
        case "datetime" if type(value) is str:
            found = datetime.fromisoformat(value)
            if found.tzinfo is not None:
                return found
        case "decimal" if type(value) is str:
            number = Decimal(value)
            if number.is_finite():
                return number
    raise ValueError(kind)
