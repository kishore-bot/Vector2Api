"""`Db.change`: numbers that the database itself counts up or down."""

from typing import TYPE_CHECKING, Any

from vector2.core.errors import Conflict, Invalid, NotFound
from vector2.data.database.conditions import _tenant_and
from vector2.data.model import Model, meta_of, quoted
from vector2.data.select import Change
from vector2.data.tenant import scope

if TYPE_CHECKING:
    from vector2.data.db import Db


async def change_numbers[M: Model](db: Db, model: type[M], key: object, changes: tuple[Change, ...]) -> M:
    """Changes numbers in the database itself, so two requests at the same
    time never lose one of their changes:

        await db.change(Stock, id, Stock.quantity.decrement(2))

    A decrement below its least value (0 unless said) changes nothing and
    raises `Conflict`. Returns the row as it is now."""
    meta = meta_of(model)
    tenant = scope(meta)
    if not changes:
        raise TypeError("say what to change: db.change(Stock, id, Stock.quantity.decrement(1))")
    values: list[Any] = [key]
    sets, guards = [], []
    for change in changes:
        if not isinstance(change, Change):
            raise TypeError(f"{change!r} is not a change. Use Stock.quantity.decrement(1)")
        column = change.column
        if column.model is not model:
            raise TypeError(f"{column!r} does not belong to {model.__name__}")
        if column.name == meta.tenant_name:
            raise Invalid(f"{column.name}: the tenant of {meta.cls.__name__} cannot change")
        field = meta.columns[column.name]
        if field.ref and meta.target(field).tenant_name:
            raise Invalid(f"{column.name}: use db.update() to set a tenant reference")
        name = quoted(column.name)
        values.append(change.by)
        by = f"${len(values)}"
        sets.append(f"{name} = {name} {'+' if change.up else '-'} {by}")
        if change.bound is not None:
            values.append(change.bound)
            if change.up:
                guards.append(f"{name} + {by} <= ${len(values)}")
            else:
                guards.append(f"{name} - {by} >= ${len(values)}")
    if len({change.column.name for change in changes}) != len(changes):
        raise TypeError("change each field once")
    if version := meta.version_name:
        sets.append(f"{quoted(version)} = {quoted(version)} + 1")
    where = " AND ".join([f"{quoted(meta.key.name)} = $1", *guards])
    where += _tenant_and(meta, tenant, values)
    sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)} WHERE {where} RETURNING {meta.names}"
    rows = await db._write(meta, sql, values)
    if rows:
        return rows[0]
    if not await db._exists(meta, key):
        raise NotFound(f"there is no such {model.__name__}")
    names = " and ".join(change.column.name for change in changes if change.bound is not None)
    raise Conflict(f"{names}: not enough left for this change")
