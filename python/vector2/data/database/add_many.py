"""`Db.add_all`: many new rows of one model in few statements."""

from typing import TYPE_CHECKING, Any

from vector2.core.errors import NotFound
from vector2.data.database.values import ROWS_TOGETHER, _insert_sql, _new_row, _tenant_refs, _together, _values
from vector2.data.model import Meta, meta_of, quoted
from vector2.data.tenant import scope

if TYPE_CHECKING:
    from vector2.data.db import Db


async def add_rows(db: Db, rows: list[Any]) -> list[Any]:
    meta = meta_of(type(rows[0]))
    tenant = scope(meta)
    if len(rows) == 1 or meta.encrypted or any(type(row) is not meta.cls for row in rows):
        return [await db.add(row) for row in rows]
    found = [_new_row(meta, row, tenant) for row in rows]
    refs: dict[str, tuple[Meta, dict[Any, None]]] = {}
    for given in found:
        for target, value in _tenant_refs(meta, given):
            refs.setdefault(target.table, (target, {}))[1][value] = None
    if not _together(meta, found, refs, tenant):
        return [await db.add(row) for row in rows]
    values = [_values(meta, given) for given in found]
    if refs:
        await hold(db, refs, tenant)
    stored: list[Any] = []
    while len(stored) < len(rows):
        n = next(size for size in ROWS_TOGETHER if size <= len(rows) - len(stored))
        part = values[len(stored):len(stored) + n]
        sql = _insert_sql(meta.table, tuple(found[0]), meta.names, n)
        made = await db._write(meta, sql, [value for row in part for value in row])
        key = meta.key.name
        if key in found[0]:
            by_key = {getattr(row, key): row for row in made}
            stored += [by_key[given[key]] for given in found[len(stored):len(stored) + n]]
        else:
            # The numbers are given in the order of VALUES. The order of RETURNING is not promised.
            stored += sorted(made, key=lambda row: getattr(row, key))
    return stored


async def hold(db: Db, refs: dict[str, tuple[Meta, dict[Any, None]]], tenant: str) -> None:
    """Checks that these rows are in the tenant, and holds them until the
    transaction ends, as `add` does. One statement for all of them."""
    values: list[Any] = [tenant]
    checks = []
    for target, keys in refs.values():
        values.append(list(keys))
        checks.append(
            f"(SELECT count(*) FROM (SELECT 1 FROM {quoted(target.table)} WHERE {quoted(target.key.name)} = "
            f"ANY(${len(values)}) AND {quoted(target.tenant_name)} = $1 ORDER BY {quoted(target.key.name)} "
            f'FOR SHARE) AS "held") AS "n{len(values)}"'
        )
    rows, _ = await db._run(f"SELECT {', '.join(checks)}", values)
    for (target, keys), n in zip(refs.values(), rows[0].values(), strict=True):
        if n != len(keys):
            raise NotFound(f"there is no such {target.cls.__name__}")
