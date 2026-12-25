"""A person's rows of one table, in parts, soft-deleted ones too."""

import itertools
from collections.abc import AsyncIterator
from typing import Any
from uuid import UUID

from vector2.data.db import Db
from vector2.data.model import meta_of
from vector2.data.select import Select
from vector2.data.soft import with_deleted
from vector2.userdata.plan import Link, Table

PART = 500


def _id(model: type, column: str, user_id: str) -> Any:
    """The user id in the type of the column, or None when it cannot be one."""
    kind = meta_of(model).columns[column].sql_type
    try:
        if kind == "bigint":
            return int(user_id) if str(int(user_id)) == user_id else None
        return UUID(user_id) if kind == "uuid" else user_id
    except ValueError:
        return None


def _conditions(table: Table, link: Link, user_id: str, found: dict[type, list]) -> list[Any]:
    column = getattr(table.model, link.column)
    if link.parent is None:
        value = _id(table.model, link.column, user_id)
        return [] if value is None else [column == value]
    return [column.in_(part) for part in itertools.batched(found.get(link.parent, ()), PART)]


async def rows_of(db: Db, table: Table, user_id: str, found: dict[type, list]) -> AsyncIterator[list[Any]]:
    """Parts of the rows. `found` holds the keys of the tables before, and gets these."""
    key = meta_of(table.model).key.name
    column = getattr(table.model, key)
    conditions = [one for link in table.links for one in _conditions(table, link, user_id, found)]
    seen: set = set()
    for condition in conditions:
        after: tuple = ()
        while True:
            with with_deleted():
                rows = await db.all(Select(table.model).where(condition, *after).order(column.asc()).limit(PART))
            # A row can fit two conditions.
            new = [row for row in rows if getattr(row, key) not in seen]
            seen.update(getattr(row, key) for row in new)
            found.setdefault(table.model, []).extend(getattr(row, key) for row in new)
            if new:
                yield new
            if len(rows) < PART:
                break
            after = (column > getattr(rows[-1], key),)
