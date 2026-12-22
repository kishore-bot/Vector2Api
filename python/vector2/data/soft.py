"""Soft delete: rows are marked, not removed, when a model has a `Deleted` field.

    class Note(Model):
        id: int = key()
        body: str
        deleted_at: Deleted = None

    await db.delete(note)          # sets deleted_at, the row stays
    await db.get(Note, note.id)    # NotFound: reads skip deleted rows
    async with with_deleted():
        await db.get(Note, note.id)   # found again
    note = await restore(db, note)    # clears deleted_at

The filter is part of `Db`, so `Repo[T]` gets it too. Raw SQL through `db.sql`
does not: it must filter `deleted_at IS NULL` itself. Deleting does not cascade
to rows that reference this one. Models without a `Deleted` field pay nothing.
"""

import contextlib
import contextvars
from typing import Any, TypeVar

from vector2.core.errors import Invalid
from vector2.data import batch
from vector2.data.model import Model, meta_of

_include = contextvars.ContextVar("vector2_with_deleted", default=False)
M = TypeVar("M", bound=Model)


def hides_deleted() -> bool:
    """Whether deleted rows are hidden right now. True unless `with_deleted()` is active."""
    return not _include.get()


@contextlib.contextmanager
def with_deleted():
    """Lets reads and writes see deleted rows in this block. Use it for admin
    screens and restores, not for normal requests."""
    batch.clear()
    token = _include.set(True)
    try:
        yield
    finally:
        _include.reset(token)
        batch.clear()


async def restore(db: Any, row: M) -> M:
    """Clears the mark of a deleted row. Raises `Invalid` when the model has no `Deleted` field."""
    meta = meta_of(type(row))
    if meta.soft_name is None:
        raise Invalid(f"{meta.cls.__name__} has no Deleted field, so there is nothing to restore")
    with with_deleted():
        return await db.update(row, **{meta.soft_name: None})
