"""The values of the rows that are written, and the text of an INSERT."""

import functools
import uuid
from typing import Any

from vector2.core.errors import Invalid
from vector2.data import batch
from vector2.data.model import Meta, Model, quoted


# Rows of one INSERT. Few sizes, so that few statements are prepared.
ROWS_TOGETHER = (128, 64, 32, 16, 8, 7, 6, 5, 4, 3, 2, 1)


def _key(row: Model, meta: Meta) -> object:
    key = getattr(row, meta.key.name)
    if key is None:
        raise TypeError(f"this {meta.cls.__name__} is not stored yet. Use what db.add returns")
    return key


def _values(meta: Meta, given: dict[str, Any]) -> list[Any]:
    """In the form for a statement. Lists and dataclasses become JSON."""
    numbers = {name: i for i, name in enumerate(meta.columns)}
    values = []
    for name, value in given.items():
        column = meta.columns[name]
        if value is None and not column.nullable:
            raise Invalid(f"{name}: is required")
        if column.is_json and value is not None:
            try:
                value = meta.reader.to_json(numbers[name], value)
            except ValueError as e:
                raise Invalid(str(e)) from e
        values.append(value)
    return values


def _new_row(meta: Meta, row: Model, tenant: str | None) -> dict[str, Any]:
    """The values of a new row. What the database fills in is left out."""
    given = {}
    for column in meta.columns.values():
        value = getattr(row, column.name)
        if column.name == meta.tenant_name and tenant is not None:
            if value is not None:
                raise Invalid(f"{column.name}: leave the tenant field empty to use the caller's tenant")
            value = tenant
        if value is None and column.made:
            if column.sql_type == "uuid":
                value = uuid.uuid7()
            elif column.sql_type != "text":
                continue  # the database knows it
        given[column.name] = value
    return given


def _tenant_refs(meta: Meta, given: dict[str, Any]) -> list[tuple[Meta, Any]]:
    """The rows of tenant models that these values point at. Each must be in the tenant."""
    refs = []
    for name, value in given.items():
        column = meta.columns[name]
        if not column.ref or value is None:
            continue
        target = meta.target(column)
        if not target.tenant_name:
            continue
        # The key is among the values only for a new row. PostgreSQL checks a reference to the row itself.
        key = given.get(meta.key.name)
        if target.table == meta.table and batch.eligible(meta, value) and type(value) is type(key) and value == key:
            continue
        refs.append((target, value))
    return refs


def _together(
    meta: Meta, found: list[dict[str, Any]], refs: dict[str, tuple[Meta, dict[Any, None]]], tenant: str | None,
) -> bool:
    """Whether one INSERT can store these rows as single ones would be stored."""
    first, key = found[0], meta.key.name
    if not first or any(given.keys() != first.keys() for given in found):
        return False
    # Without one tenant for all, or when rows may point at each other, each row has its own check.
    if refs and (tenant is None or meta.table in refs):
        return False
    if key in first:
        # The answer is matched by key.
        return all(batch.eligible(meta, given[key]) for given in found)
    return batch.numbered(meta)


@functools.lru_cache(maxsize=256)
def _insert_sql(table: str, names: tuple[str, ...], returned: str, rows: int) -> str:
    n = len(names)
    places = ", ".join(f"({', '.join(f'${row * n + i + 1}' for i in range(n))})" for row in range(rows))
    return f"INSERT INTO {quoted(table)} ({', '.join(map(quoted, names))}) VALUES {places} RETURNING {returned}"


def _insert_checked(
    meta: Meta, given: dict[str, Any], values: list[Any], refs: list[tuple[Meta, Any]], tenant: str | None,
) -> tuple[str, list[Any]]:
    """An INSERT that stores the row only when every row in `refs` is in the
    tenant. It holds them until the transaction ends, as separate checks would."""
    params = [*values, tenant]
    checks = []
    for target, value in refs:
        params.append(value)
        checks.append(
            f"(SELECT true FROM {quoted(target.table)} WHERE {quoted(target.key.name)} = ${len(params)} "
            f"AND {quoted(target.tenant_name)} = ${len(values) + 1} FOR SHARE)"
        )
    # No casts: PostgreSQL takes the types from the columns, as it does for VALUES.
    places = ", ".join(f"${i + 1}" for i in range(len(given)))
    return (
        f"INSERT INTO {quoted(meta.table)} ({', '.join(map(quoted, given))}) SELECT {places} "
        f"WHERE {' AND '.join(checks)} RETURNING {meta.names}",
        params,
    )
