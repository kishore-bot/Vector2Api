"""`Db.save_by`: add a row, or change the one with the same unique key."""

import dataclasses
from typing import TYPE_CHECKING, Any

from vector2.core.errors import Conflict
from vector2.data.database.values import _new_row, _tenant_refs, _values
from vector2.data.model import Meta, quoted
from vector2.data.select import Select
from vector2.data.soft import hides_deleted
from vector2.data.tenant import scope

if TYPE_CHECKING:
    from vector2.data.db import Db


# A save that keeps losing against others gives up.
_SAVE_TRIES = 5

_NOT_SAVED = "this {} could not be saved: it was changed or deleted meanwhile. Read it again"


async def save_by_statement(db: Db, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any]) -> Any:
    """One INSERT ... ON CONFLICT: the database decides which of the two it is."""
    if meta.encrypted:
        # A value is sealed for the key of its row, which is only known after the row is found.
        return await db._save_in_steps(meta, row, fields, changes, add_first=False)
    tenant = scope(meta)
    given = _new_row(meta, row, tenant)
    read = None
    if version := meta.version_name:
        read = given.pop(version, None)
    values = _values(meta, given)
    table = quoted(meta.table)
    # Something must be set, or the row would not be returned.
    sets = [f"{quoted(name)} = EXCLUDED.{quoted(name)}" for name in (changes or meta.unique_keys[fields][:1])]
    where = []
    if tenant is not None:
        values.append(tenant)
        where.append(f"{table}.{quoted(meta.tenant_name)} = ${len(values)}")
    if meta.soft_name and hides_deleted():
        where.append(f"{table}.{quoted(meta.soft_name)} IS NULL")
    if version:
        sets.append(f"{quoted(version)} = {table}.{quoted(version)} + 1")
        if read is not None:
            values.append(read)
            where.append(f"{table}.{quoted(version)} = ${len(values)}")
    places = ", ".join(f"${i + 1}" for i in range(len(given)))
    sql = (
        f"INSERT INTO {table} ({', '.join(map(quoted, given))}) VALUES ({places}) "
        f"ON CONFLICT ({', '.join(map(quoted, fields))}) DO UPDATE SET {', '.join(sets)}"
        f"{' WHERE ' + ' AND '.join(where) if where else ''} RETURNING {meta.names}"
    )
    row_tenant = given[meta.tenant_name] if meta.tenant_name else None
    rows = await db._write_refs(meta, sql, values, _tenant_refs(meta, given), row_tenant)
    if not rows:
        raise Conflict(_NOT_SAVED.format(meta.cls.__name__))
    return rows[0]


async def save_in_steps(
    db: Db, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any], *, add_first: bool,
) -> Any:
    """For databases without a safe single statement: add, or else read and
    change. The unique key of the database keeps it at one row."""
    wanted = Select(meta.cls).where(
        *(getattr(meta.cls, name) == getattr(row, name) for name in meta.unique_keys[fields])
    )
    version = meta.version_name
    inside = db._in_transaction()
    failed: Conflict | None = None
    for attempt in range(_SAVE_TRIES):
        found = None
        if attempt or not add_first:
            # A locking read sees what another transaction has stored meanwhile.
            found = await db.first(wanted.lock() if inside and add_first else wanted)
            if found is None and failed is not None and inside:
                break
        try:
            if found is None:
                return await db.add(dataclasses.replace(row, **{version: None}) if version else row)
            if version and getattr(row, version) not in (None, getattr(found, version)):
                raise Conflict(_NOT_SAVED.format(meta.cls.__name__))
            return await db.update(found, **changes) if changes else found
        except Conflict as error:
            # Inside a transaction a lost race may have ended it, so nothing more is written there.
            # Also a refused add has ended the transaction, except on MySQL, which adds first.
            if inside and (not add_first or getattr(error, "busy", False)):
                raise
            failed = error
    raise failed if failed else Conflict(_NOT_SAVED.format(meta.cls.__name__))
