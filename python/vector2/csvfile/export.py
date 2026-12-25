"""A streamed CSV download. Rows are read and sent in parts, so memory stays flat."""

import csv
import enum
import io
import itertools
import re
from collections.abc import AsyncIterable, AsyncIterator, Iterable
from datetime import date
from decimal import Decimal
from typing import Any
from uuid import UUID

from vector2.core.errors import Invalid
from vector2.core.reply import Reply
from vector2.csvfile.columns import columns_of
from vector2.data import batch
from vector2.data.model import meta_of
from vector2.data.repo import Query

PART = 1000
# A spreadsheet runs a text that starts with one of these as a formula.
_FORMULA = ("=", "+", "-", "@", "\t", "\r", "\n")
_NAME = re.compile(r"[A-Za-z0-9_][A-Za-z0-9._ -]{0,99}")


def csv_reply(source: Query | Iterable[Any] | AsyncIterable[Any], row: type, *, name: str = "export.csv",
              bom: bool = False) -> Reply:
    """A download of `source` with the fields of `row` as columns:

        @query(allow="orders:read")
        async def export(self) -> Reply:
            return csv_reply(self.orders.find(), OrderLine, name="orders.csv")

    `source` is a query of a repository, without `order` or `limit` (it is read
    by key), or rows from an iterator. Each row needs the fields of `row` as
    attributes. `bom=True` helps older spreadsheets to read UTF-8."""
    if not _NAME.fullmatch(name):
        raise Invalid("a file name has letters, digits, spaces, dots, _ and -")
    names = [field.name for field in columns_of(row)]
    if isinstance(source, Query) and (source._select.sorts or source._select.most is not None):
        raise Invalid("an export reads by key, so its query has no order and no limit")
    if isinstance(source, Query) and batch.request() is None:
        # The rows are read after the method returned, in the tenant of its caller.
        raise TypeError("csv_reply of a query belongs in a route that is an async def")
    headers = (("content-type", "text/csv; charset=utf-8"),
               ("content-disposition", f'attachment; filename="{name}"'),
               ("x-content-type-options", "nosniff"), ("cache-control", "no-store"))
    return Reply(200, headers, _body(source, names, bom, batch.later()))


async def _body(source: Any, names: list[str], bom: bool, resume: Any) -> AsyncIterator[bytes]:
    head = _encode([[_safe(name) for name in names]])
    yield b"\xef\xbb\xbf" + head if bom else head
    parts = _by_key(source) if isinstance(source, Query) else _in_parts(source)
    while True:
        # The request is put back only while reading, never across a yield.
        with resume():
            part = await anext(parts, None)
        if part is None:
            return
        yield _encode([[_cell(getattr(item, name)) for name in names] for item in part])


async def _by_key(query: Query) -> AsyncIterator[list[Any]]:
    db, select = query._repo.db, query._select
    name = meta_of(select.model).key.name
    column = getattr(select.model, name)
    after: tuple = ()
    while True:
        found = await db.all(select.where(*after).order(column.asc()).limit(PART))
        if found:
            yield found
        if len(found) < PART:
            return
        after = (column > getattr(found[-1], name),)


async def _in_parts(rows: Iterable[Any] | AsyncIterable[Any]) -> AsyncIterator[list[Any]]:
    if not isinstance(rows, AsyncIterable):
        for part in itertools.batched(rows, PART):
            yield list(part)
        return
    part: list[Any] = []
    async for item in rows:
        part.append(item)
        if len(part) == PART:
            yield part
            part = []
    if part:
        yield part


def _encode(lines: list[list[str]]) -> bytes:
    text = io.StringIO(newline="")
    csv.writer(text).writerows(lines)
    return text.getvalue().encode("utf-8")


def _safe(text: str) -> str:
    return f"'{text}" if text.startswith(_FORMULA) else text


def _cell(value: Any) -> str:
    """Numbers and dates stay as they are. Only text can be taken for a formula."""
    if isinstance(value, enum.Enum):
        value = value.value
    if value is None:
        return ""
    if isinstance(value, str):
        return _safe(value)
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int | float | Decimal | UUID):
        return str(value)
    if isinstance(value, date):
        return value.isoformat()
    raise TypeError(f"one CSV cell cannot hold a {type(value).__name__}")
