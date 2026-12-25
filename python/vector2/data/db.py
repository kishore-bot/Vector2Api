"""The database, as units see it."""

import asyncio
import contextlib
import dataclasses
import functools
import json
import logging
import re
import time
import uuid
from collections.abc import AsyncIterator, Iterable
from datetime import date, datetime
from decimal import Decimal
from pathlib import Path
from string.templatelib import Interpolation, Template
from typing import Any, Never, overload

from vector2.core import osfs
from vector2 import _native
from vector2.data import batch
lazy from vector2.data import group, paging  # only an app that groups or pages loads them
lazy from vector2.data.cache import QueryCache  # pickle and copy load only with a database
from vector2.data.monitor import Monitor
from vector2.data.only import filtered
from vector2.data.query_observer import observe
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import (
    Conflict,
    DatabaseError,
    DeadlineExceeded,
    Forbidden,
    Invalid,
    NotFound,
    StartupError,
    Unavailable,
    VectorError,
)
from vector2.data.model import Meta, Model, constraint, meta_of, quoted
from vector2.data.schema import create_sql
from vector2.data.select import Change, Column, Condition, Given, Place, Select, is_tenant
from vector2.data.soft import hides_deleted, marks_only
from vector2.data.tenant import check_sql, is_unscoped, scope
from vector2.data.texts import sql_of
from vector2.data.view import View, root_of, view_of
from vector2.data.tx import Contended, Isolation, current, transaction
from vector2.core.types import shape_of
from vector2.runtime import pulse

log = logging.getLogger("vector2")

# Without a limit a query may give so many rows. More is an error, because a
# table grows, and one day the answer would be too large.
UNLIMITED = 1000
# Rows that one `set_many` changes. Bigger dicts are split by the caller.
SET_MANY_LIMIT = 1000
# Rows that one `add_all` may store. Bigger lists are split by the caller.
ADD_ALL_LIMIT = 1000
# A save that keeps losing against others gives up.
_SAVE_TRIES = 5
_NOT_SAVED = "this {} could not be saved: it was changed or deleted meanwhile. Read it again"
# Rows of one INSERT. Few sizes, so that few statements are prepared.
ROWS_TOGETHER = (128, 64, 32, 16, 8, 7, 6, 5, 4, 3, 2, 1)
# Conditions of one `counts`.
MOST_COUNTS = 100

_MAKERS = {
    "date": date.fromisoformat,
    "datetime": datetime.fromisoformat,
    "uuid": uuid.UUID,
    "decimal": Decimal,
    "json": json.loads,
}


KEYS = "vector2_idempotency"
# How long a stored answer is given again.
KEY_HOURS = 24


class KeyReused(VectorError):
    """The client sent an Idempotency-Key again, with another request."""

    status = 422
    code = "E_IDEMPOTENCY_KEY"


class PoolTimeout(Unavailable):
    """All database connections were in use for too long."""

    code = "E_POOL_TIMEOUT"


class DatabaseDown(Unavailable):
    """The database cannot be reached, or the connection broke."""

    code = "E_DATABASE_DOWN"


@filtered
class Db:
    """The database of `[database]` in `vector.toml`. A unit asks for it by its
    type:

        @unit
        class Orders:
            db: Db

    In a `@command` every call belongs to the transaction of the command. It
    is committed when the command returns, and rolled back when it raises.
    Elsewhere every call is stored at once, on its own, unless it is inside
    `async with db.transaction():`.
    """

    # The keys of `Encrypted()` fields. `open_db` sets them.
    _keys = None
    # Seconds. `[database]` in vector.toml sets them.
    transaction_timeout = 10.0
    long_transaction = 1.0

    def __init__(self, native: _native.Database, *, read_only: bool = False):
        self._native = native
        self._admin_sql = False
        self._monitor = Monitor(native, read_only)
        self._cache: QueryCache | None = None
        self._replicas = None
        self._readers: dict[type, _native.Reader] = {}

    def diagnostics(self) -> dict[str, Any]:
        """Snapshot this worker's pools and query counts without SQL or parameter values."""
        result = self._monitor.snapshot()
        result["replicas"] = [
            {"healthy": m.healthy, **m.db._monitor.snapshot()}
            for m in self._replicas.monitors
        ] if self._replicas else []
        return result

    def transaction(
        self, isolation: Isolation | None = None, *, read_only: bool = False
    ) -> contextlib.AbstractAsyncContextManager[None]:
        """Everything inside happens together, or not at all:

            async with db.transaction():
                await db.change(Stock, id, Stock.quantity.decrement(1))
                await db.add(Order(...))

        Inside a command, or inside another one, it is a savepoint: when it
        raises, only its part is undone, and the command can go on. While it
        is open, other tasks of the command wait with their statements.
        """
        return transaction(self, isolation, read_only)

    # Encrypted fields

    def _sealed(self, meta: Meta, values: dict[str, Any], tenant: str | None, key: object) -> dict[str, Any]:
        if not meta.encrypted:
            return values
        from vector2.data.crypt import seal_values

        return seal_values(self._keys, meta, values, tenant, key)

    def _opened(self, meta: Meta, row: Any) -> Any:
        if not meta.encrypted:
            return row
        from vector2.data.crypt import open_row

        return open_row(self._keys, meta, row)

    def _all_opened(self, meta: Meta, rows: list[Any]) -> list[Any]:
        return [self._opened(meta, row) for row in rows] if meta.encrypted else rows

    # Reading

    async def get[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M:
        """The row with this key. Raises `NotFound`, which the client sees as 404.
        With `lock=True` nobody else can change it until the transaction ends.
        Use `fresh=True` to bypass the request's remembered rows."""
        found = await self.find(model, key, lock=lock, fresh=fresh)
        if found is None:
            raise NotFound(f"there is no such {model.__name__}")
        return found

    async def find[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M | None:
        """The row with this key, or None. Use fresh=True to bypass remembered rows."""
        meta = meta_of(model)
        tenant = scope(meta)
        if fresh or lock:
            batch.clear()
        state = batch.state()
        handle = current()
        if handle is not None and state is not None and not lock and not fresh and handle.tx._begun is not None:
            await handle.tx.enter(handle, self)
        # A batched read would skip the soft-delete filter, so soft models always go to SQL.
        if state and not lock and not fresh and state.waiters < 4096 and not meta.soft_name and not meta.encrypted and batch.eligible(meta, key):
            return await state.find(self, handle, meta, key, tenant)
        generation = state.generation if state else 0
        sql = f"SELECT {meta.names} FROM {quoted(meta.table)} WHERE {quoted(meta.key.name)} = $1"
        values = [key]
        sql += _tenant_and(meta, tenant, values)
        if lock:
            _need_transaction("lock=True")
            sql += " FOR UPDATE"
        rows, _ = await self._read(sql, values, meta.reader)
        if state:
            state.remember(self, handle, meta, rows, generation, tenant)
        return self._opened(meta, rows[0]) if rows else None

    async def all[M: Model](self, select: Select[M] | type[M], *, cache: str | float | None = None) -> list[M]:
        """All rows of a query. One without `.limit()` may give 1,000 rows. More
        is an error, so nothing is left out in silence. cache="30s" opts into
        worker-local reuse outside transactions and locks."""
        select = _select(select)
        rows = await self._rows(select, select.most or UNLIMITED + 1, cache)
        if select.most is None and len(rows) > UNLIMITED:
            raise DatabaseError(
                f"a query for {select.model.__name__} found more than {UNLIMITED} rows. "
                "Add .limit(...) and read them in parts"
            )
        return rows

    async def first[M: Model](self, select: Select[M] | type[M]) -> M | None:
        """The first row of a query, or None."""
        rows = await self._rows(_select(select), 1)
        return rows[0] if rows else None

    async def page[M: Model](
        self, select: Select[M] | type[M], *, size: int = 20, after: str | None = None,
    ) -> paging.Page[M]:
        """One page of the rows, with the total. See `vector2.data.paging`:

            page = await db.page(Select(Order).newest(), size=20, after=cursor)

        `page.next` goes back in as `after`. `size` is at most 1,000."""
        select = _select(select)
        wanted, sorts = paging.prepare(select, size, after)
        rows = await self.all(wanted)
        return paging.page_of(rows, size, sorts, await self.count(select))

    async def count(self, select: Select[Any] | type[Model]) -> int:
        """How many rows fit. A limit does not matter here."""
        select = _select(select)
        if select.locking:
            raise TypeError("count() takes no lock. Lock the rows with db.all(...)")
        meta = meta_of(select.model)
        select = _scoped_select(select, meta, scope(meta))
        sql, values = sql_of(_places, "count", select, select.count_sql)
        rows, _ = await self._read(sql, values)
        return rows[0]["count"]

    async def counts(self, select: Select[Any] | type[Model], *conditions: Condition | bool) -> list[int]:
        """Several counts of the same rows in one query: first how many rows the
        query finds, then for each condition how many of these fit it too:

            total, open_, late = await db.counts(
                Select(Task).where(Task.project_id == id),
                Task.state == "open", Task.due_on < today,
            )

        PostgreSQL, SQLite and MySQL read the rows once, so the numbers belong
        together. MongoDB and Neo4j count each on its own."""
        select, parts = counted(_select(select), conditions)
        meta = meta_of(select.model)
        select = _scoped_select(select, meta, scope(meta))
        sql, values = sql_of(_places, "counts", select, lambda place: select.counts_sql(place, parts), parts=parts)
        rows, _ = await self._read(sql, values)
        return list(rows[0].values())

    async def counts_of(self, ref: Column, key: object, *conditions: Condition | bool) -> list[int]:
        """Several counts of the rows that point at one row, as `counts` gives
        them. Raises `NotFound` when that row does not exist for the caller:

            total, open_ = await db.counts_of(Task.project_id, id, Task.state == "open")

        On PostgreSQL the check and the counts are one statement."""
        root = root_of(ref, "counts_of")
        meta = meta_of(ref.model)
        select, parts = counted(Select(ref.model).where(ref == key), conditions)
        select = _scoped_select(select, meta, scope(meta))
        tenant = scope(root)
        hidden = bool(root.soft_name) and hides_deleted()

        def render(place: Place) -> str:
            sql = (
                f"{select.counts_sql(place, parts)} HAVING EXISTS (SELECT 1 FROM {quoted(root.table)} "
                f"WHERE {quoted(root.key.name)} = {place(key)}"
            )
            if tenant is not None:
                sql += f" AND {quoted(root.tenant_name)} = {place(tenant)}"
            return sql + (f" AND {quoted(root.soft_name)} IS NULL)" if hidden else ")")

        sql, values = sql_of(
            _places, ("counts of", ref.name, tenant is None, hidden), select, render,
            parts=parts, last=(key,) if tenant is None else (key, tenant),
        )
        rows, _ = await self._read(sql, values)
        if not rows:
            raise NotFound(f"there is no such {root.cls.__name__}")
        return list(rows[0].values())

    async def group[V](self, result: type[V], select: Select[Any] | type[Model]) -> list[V]:
        """Rows in groups, as the dataclass `result` says. See `vector2.data.group`:

            @dataclass
            class ByState:
                state: str
                orders: Annotated[int, CountRows()]
                total: Annotated[Decimal, Sum(Order.total)]

            rows = await db.group(ByState, Select(Order).where(Order.paid == True))

        More than 1,000 groups need a `.limit()`."""
        select = _select(select)
        view = group.view_of(result, select.model)
        grouping = group.grouped_select(select, view)
        rows = await self._grouped(select, grouping)
        return group.rows_of(view, grouping, rows, select.most is not None)

    async def sum(self, column: Column, select: Select[Any] | None = None) -> Any:
        """The sum of a column over the rows of the query, 0 when there is none:
        `await db.sum(Order.total, Select(Order).where(Order.paid == True))`."""
        found = await self._one_number(group.Sum, column, select)
        return group.zero(_kind(column)) if found is None else found

    async def avg(self, column: Column, select: Select[Any] | None = None) -> Any:
        """The average of a column, or None when there is nothing to average."""
        return await self._one_number(group.Avg, column, select)

    async def min(self, column: Column, select: Select[Any] | None = None) -> Any:
        """The smallest value of a column, or None."""
        return await self._one_number(group.Min, column, select)

    async def max(self, column: Column, select: Select[Any] | None = None) -> Any:
        """The largest value of a column, or None."""
        return await self._one_number(group.Max, column, select)

    async def _one_number(self, function: type, column: Column, select: Select[Any] | None) -> Any:
        if not isinstance(column, Column):
            raise TypeError("say which column, such as db.sum(Order.total)")
        select = _select(column.model if select is None else select)
        if select.model is not column.model:
            raise TypeError(f"{column!r} does not belong to {select.model.__name__}")
        (row,) = await self.group(group.one(function, column), select)
        return row.value

    async def _grouped(self, select: Select[Any], grouping: group.Grouping) -> list[dict[str, Any]]:
        meta = meta_of(select.model)
        select = _scoped_select(select, meta, scope(meta))
        values: list[Any] = []
        place = _places(values)
        names = [f'{quoted(name)} AS "g{i}"' for i, name in enumerate(grouping.by)]
        for i, (function, column) in enumerate(grouping.parts):
            names.append(f'{function}({"*" if column is None else quoted(column)}) AS "a{i}"')
        sql = f"SELECT {', '.join(names)} FROM {quoted(meta.table)}{select._where(place)}"
        if grouping.by:
            order = (f"{quoted(name)}{' DESC' if down else ''}" for name, down in group.order_of(select, grouping))
            sql += f" GROUP BY {', '.join(map(quoted, grouping.by))} ORDER BY {', '.join(order)}"
        rows, _ = await self._read(f"{sql} LIMIT {place(grouping.rows)}", values)
        return rows

    async def _rows(self, select: Select[Any], most: int, cache=None) -> list[Any]:
        meta = meta_of(select.model)
        tenant = scope(meta)
        select = _scoped_select(select, meta, tenant)
        if select.locking:
            _need_transaction(".lock()")
        sql, values = sql_of(_places, "rows", select, lambda place: select.rows_sql(place, most), last=(most,))
        state = batch.state()
        generation = state.generation if state else 0
        req = batch.request()
        if cache is not None and req and req.replica:
            raise ValueError("cache cannot be combined with replica=True, use a primary query")
        if (
            cache is not None and not select.locking and current() is None
            and self._cache and not is_unscoped()
        ):
            with pulse._during("cache"):
                rows = await self._cache.read(self, meta, sql, values, cache)
        else:
            rows, _ = await self._read(sql, values, meta.reader)
        if state:
            state.remember(self, current(), meta, rows, generation, tenant)
        return self._all_opened(meta, rows)

    async def load[V](self, view: type[V], key: object) -> V:
        """A row and its children, as the class `view` says, in one query:

            @dataclass
            class OrderFull:
                id: int
                lines: Annotated[list[Line], Children(Line.order_id)]

            order = await db.load(OrderFull, id)

        Raises `NotFound` when there is no such row. See `vector2.data.view`."""
        about = view_of(view)
        row = await self._load_view(about, key)
        if row is None:
            raise NotFound(f"there is no such {about.root.cls.__name__}")
        return row

    async def _load_view(self, view: View, key: object) -> Any:
        sql, values = view.query(key)
        rows, _ = await self._read(sql, values, self._reader(view.cls))
        return rows[0] if rows else None

    async def reach[M: Model](self, row: Model, model: type[M], *, depth: int = 2, limit: int = 100) -> list[M]:
        """Graph paths: the rows of `model` reachable from `row`. Needs Neo4j."""
        raise DatabaseError(
            "reach needs Neo4j, because it walks graph paths. Use a Neo4j database for it, "
            "or read the rows with a query"
        )

    # Writing

    async def add[M: Model](self, row: M) -> M:
        """Stores a new row and returns it as it is in the database, with its
        key. For a scoped model, leave the tenant field empty to use the caller's
        tenant. The object that was passed stays as it was."""
        meta = meta_of(type(row))
        given = _new_row(meta, row, scope(meta))
        if meta.encrypted:
            owner = given.get(meta.tenant_name) if meta.tenant_name else None
            given = self._sealed(meta, given, owner, given.get(meta.key.name))
        names = ", ".join(map(quoted, given))
        places = ", ".join(f"${i + 1}" for i in range(len(given)))
        into = f"({names}) VALUES ({places})" if given else "DEFAULT VALUES"
        sql = f"INSERT INTO {quoted(meta.table)} {into} RETURNING {meta.names}"
        tenant = given[meta.tenant_name] if meta.tenant_name else None
        values = _values(meta, given)
        refs = _tenant_refs(meta, given)
        if refs:
            rows = await self._write(meta, *_insert_checked(meta, given, values, refs, tenant))
            if rows:
                return rows[0]
            # A reference is missing. The steps below find out which one.
        rows = await self._write_refs(meta, sql, values, refs, tenant)
        return rows[0]

    async def save_by[M: Model](self, row: M, *columns: Column) -> M:
        """Adds the row, or changes the one that has the same values in these
        columns, and returns what is stored:

            await db.save_by(Order(number="A-1", total=5), Order.number)

        The columns are those of one `Unique()` or `unique=[...]`. Two calls at
        the same moment give one row. A row of another tenant is never touched,
        and a deleted row stays deleted: both are a `Conflict`. With a
        `version()`, a row that carries one must still be the stored one."""
        meta = meta_of(type(row))
        fields = _unique_key(meta, columns)
        changes = {
            name: getattr(row, name) for name, column in meta.columns.items()
            if column.made is None and not column.soft and name != meta.tenant_name
            and name not in meta.unique_keys[fields]
        }
        for name in meta.unique_keys[fields]:
            if getattr(row, name) is None:
                raise Invalid(f"{name}: is required")
        return await self._save_by(meta, row, fields, changes)

    async def _save_by(self, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any]) -> Any:
        """One INSERT ... ON CONFLICT: the database decides which of the two it is."""
        if meta.encrypted:
            # A value is sealed for the key of its row, which is only known after the row is found.
            return await self._save_in_steps(meta, row, fields, changes, add_first=False)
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
        rows = await self._write_refs(meta, sql, values, _tenant_refs(meta, given), row_tenant)
        if not rows:
            raise Conflict(_NOT_SAVED.format(meta.cls.__name__))
        return rows[0]

    async def _save_in_steps(
        self, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any], *, add_first: bool,
    ) -> Any:
        """For databases without a safe single statement: add, or else read and
        change. The unique key of the database keeps it at one row."""
        wanted = Select(meta.cls).where(
            *(getattr(meta.cls, name) == getattr(row, name) for name in meta.unique_keys[fields])
        )
        version = meta.version_name
        inside = self._in_transaction()
        failed: Conflict | None = None
        for attempt in range(_SAVE_TRIES):
            found = None
            if attempt or not add_first:
                # A locking read sees what another transaction has stored meanwhile.
                found = await self.first(wanted.lock() if inside and add_first else wanted)
                if found is None and failed is not None and inside:
                    break
            try:
                if found is None:
                    return await self.add(dataclasses.replace(row, **{version: None}) if version else row)
                if version and getattr(row, version) not in (None, getattr(found, version)):
                    raise Conflict(_NOT_SAVED.format(meta.cls.__name__))
                return await self.update(found, **changes) if changes else found
            except Conflict as error:
                # Inside a transaction a lost race may have ended it, so nothing more is written there.
                # Also a refused add has ended the transaction, except on MySQL, which adds first.
                if inside and (not add_first or getattr(error, "busy", False)):
                    raise
                failed = error
        raise failed if failed else Conflict(_NOT_SAVED.format(meta.cls.__name__))

    def _in_transaction(self) -> bool:
        return current() is not None

    async def add_all[M: Model](self, rows: Iterable[M]) -> list[M]:
        """Stores up to 1,000 new rows, all or none, and returns them in the same
        order. PostgreSQL stores rows of one model together in a few statements.
        In a transaction a duplicate ends it, as for `add`."""
        rows = list(rows)
        if len(rows) > ADD_ALL_LIMIT:
            raise Invalid(f"add_all stores up to {ADD_ALL_LIMIT} rows at a time. Split the list")
        if not rows:
            return []
        if current() is not None:
            return await self._add_rows(rows)
        async with self.transaction():
            return await self._add_rows(rows)

    async def _add_rows(self, rows: list[Any]) -> list[Any]:
        meta = meta_of(type(rows[0]))
        tenant = scope(meta)
        if len(rows) == 1 or meta.encrypted or any(type(row) is not meta.cls for row in rows):
            return [await self.add(row) for row in rows]
        found = [_new_row(meta, row, tenant) for row in rows]
        refs: dict[str, tuple[Meta, dict[Any, None]]] = {}
        for given in found:
            for target, value in _tenant_refs(meta, given):
                refs.setdefault(target.table, (target, {}))[1][value] = None
        if not _together(meta, found, refs, tenant):
            return [await self.add(row) for row in rows]
        values = [_values(meta, given) for given in found]
        if refs:
            await self._hold(refs, tenant)
        stored: list[Any] = []
        while len(stored) < len(rows):
            n = next(size for size in ROWS_TOGETHER if size <= len(rows) - len(stored))
            part = values[len(stored):len(stored) + n]
            sql = _insert_sql(meta.table, tuple(found[0]), meta.names, n)
            made = await self._write(meta, sql, [value for row in part for value in row])
            key = meta.key.name
            if key in found[0]:
                by_key = {getattr(row, key): row for row in made}
                stored += [by_key[given[key]] for given in found[len(stored):len(stored) + n]]
            else:
                # The numbers are given in the order of VALUES. The order of RETURNING is not promised.
                stored += sorted(made, key=lambda row: getattr(row, key))
        return stored

    async def _hold(self, refs: dict[str, tuple[Meta, dict[Any, None]]], tenant: str) -> None:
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
        rows, _ = await self._run(f"SELECT {', '.join(checks)}", values)
        for (target, keys), n in zip(refs.values(), rows[0].values(), strict=True):
            if n != len(keys):
                raise NotFound(f"there is no such {target.cls.__name__}")

    async def update[M: Model](self, row: M, **changes: Any) -> M:
        """Changes these fields of the row and returns it as it is now. Raises
        `NotFound` when it was deleted meanwhile."""
        meta = meta_of(type(row))
        tenant = scope(meta)
        if not changes:
            raise TypeError("say what to change: db.update(order, quantity=5)")
        for name in changes:
            if name not in meta.columns:
                raise TypeError(f"{meta.cls.__name__} has no field {name!r}")
            if name == meta.key.name:
                raise TypeError(f"the key of {meta.cls.__name__} cannot change")
            if name == meta.version_name:
                raise TypeError(f"the version of {meta.cls.__name__} counts by itself")
            if name == meta.tenant_name:
                raise Invalid(f"{name}: the tenant of {meta.cls.__name__} cannot change")
        stored = changes
        if meta.encrypted:
            owner = tenant if tenant is not None or not meta.tenant_name else getattr(row, meta.tenant_name)
            stored = self._sealed(meta, changes, owner, _key(row, meta))
        values = [_key(row, meta), *_values(meta, stored)]
        sets = [f"{quoted(name)} = ${i + 2}" for i, name in enumerate(changes)]
        where = f"{quoted(meta.key.name)} = $1"
        where += _tenant_and(meta, tenant, values)
        if version := meta.version_name:
            # Somebody who read the row before us and wrote first wins. We do
            # not overwrite what we never saw.
            sets.append(f"{quoted(version)} = {quoted(version)} + 1")
            values.append(getattr(row, version))
            where += f" AND {quoted(version)} = ${len(values)}"
        sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)} WHERE {where} RETURNING {meta.names}"
        rows = await self._write_refs(meta, sql, values, _tenant_refs(meta, changes), tenant, key=values[0])
        if not rows:
            raise await self._missing(meta, values[0])
        return rows[0]

    async def change[M: Model](self, model: type[M], key: object, *changes: Change) -> M:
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
        rows = await self._write(meta, sql, values)
        if rows:
            return rows[0]
        if not await self._exists(meta, key):
            raise NotFound(f"there is no such {model.__name__}")
        names = " and ".join(change.column.name for change in changes if change.bound is not None)
        raise Conflict(f"{names}: not enough left for this change")

    async def set_many[M: Model](
        self, model: type[M], column: Column, values: dict[object, Any], *, keep_version: bool = False
    ) -> list[M]:
        """Sets one field of many rows, each to its own value, in one transaction:

            await db.set_many(Item, Item.position, {item_id: 1, other_id: 2}, keep_version=True)

        All or none: a key with no row of this tenant (or a deleted one) raises
        `NotFound` and nothing changes. Keys are the model's keys, at most
        `SET_MANY_LIMIT` at a time. A model with a `version()` needs
        `keep_version=True`, which says that these changes do not count as a new
        version, so a reader who read the old version gets no `Conflict`."""
        meta = set_many_checks(model, column, values, keep_version)
        tenant = scope(meta)
        name = column.name
        moved = {}
        async with self.transaction():
            for key, value in in_lock_order(values):
                (stored,) = _values(meta, self._sealed(meta, {name: value}, tenant, key))
                sql = f"UPDATE {quoted(meta.table)} SET {quoted(name)} = $2 WHERE {quoted(meta.key.name)} = $1"
                params: list[Any] = [key, stored]
                sql += _tenant_and(meta, tenant, params)
                sql += f" RETURNING {meta.names}"
                rows = await self._write(meta, sql, params)
                if not rows:
                    raise NotFound(f"there is no such {model.__name__} with key {key!r}")
                moved[key] = rows[0]
        return [moved[key] for key in values]

    async def delete(self, row: Model) -> None:
        """Deletes the row. Raises `NotFound` when it is gone already, and
        `Conflict` when another row still needs it, or when it has a version
        and somebody changed it since it was read."""
        meta = meta_of(type(row))
        tenant = scope(meta)
        values = [_key(row, meta)]
        if marks_only(meta):
            # A soft delete marks the row. _tenant_and skips rows that are marked already.
            sql = f"UPDATE {quoted(meta.table)} SET {quoted(meta.soft_name)} = now()"
            if version := meta.version_name:
                sql += f", {quoted(version)} = {quoted(version)} + 1"
            sql += f" WHERE {quoted(meta.key.name)} = $1"
        else:
            sql = f"DELETE FROM {quoted(meta.table)} WHERE {quoted(meta.key.name)} = $1"
        if version := meta.version_name:
            values.append(getattr(row, version))
            sql += f" AND {quoted(version)} = $2"
        sql += _tenant_and(meta, tenant, values)
        try:
            _, changed = await self._run(sql, values)
            self._changed(meta.table)
        except DatabaseError as e:
            if e.code in ("23503", "23001"):
                raise Conflict(f"this {meta.cls.__name__} is still in use") from e
            raise
        if not changed:
            raise await self._missing(meta, values[0])

    async def _missing(self, meta: Meta, key: object) -> Exception:
        """Why a row with a version was not written."""
        if meta.version_name and await self._exists(meta, key):
            return Conflict(
                f"this {meta.cls.__name__} was changed by somebody else since it was read. "
                "Read it again"
            )
        return NotFound(f"there is no such {meta.cls.__name__}")

    async def _exists(self, meta: Meta, key: object) -> bool:
        values = [key]
        sql = f"SELECT 1 FROM {quoted(meta.table)} WHERE {quoted(meta.key.name)} = $1"
        sql += _tenant_and(meta, scope(meta), values)
        rows, _ = await self._run(sql, values)
        return bool(rows)

    async def _write_refs(
        self, meta: Meta, sql: str, values: list[Any], refs: list[tuple[Meta, Any]],
        tenant: str | None, *, key: object = None,
    ) -> list[Any]:
        if not refs:
            return await self._write(meta, sql, values)
        # Hold the checked rows through the write on the primary. A replica or
        # an unlocked preflight could certify a row that was since replaced.
        async with self.transaction():
            if tenant is None and key is not None:
                source, _ = await self._run(
                    f"SELECT {quoted(meta.tenant_name)} FROM {quoted(meta.table)} "
                    f"WHERE {quoted(meta.key.name)} = $1 FOR UPDATE",
                    [key],
                )
                if not source:
                    raise NotFound(f"there is no such {meta.cls.__name__}")
                tenant = source[0][meta.tenant_name]
            for target, value in refs:
                found, _ = await self._run(
                    f"SELECT 1 FROM {quoted(target.table)} WHERE {quoted(target.key.name)} = $1 "
                    f"AND {quoted(target.tenant_name)} = $2 FOR SHARE",
                    [value, tenant],
                )
                if not found:
                    raise NotFound(f"there is no such {target.cls.__name__}")
            return await self._write(meta, sql, values)

    async def _write(self, meta: Meta, sql: str, values: list[Any]) -> list[Any]:
        try:
            rows, _ = await self._run(sql, values, meta.reader)
            self._changed(meta.table)
        except DatabaseError as e:
            if explained := _explained(e, meta):
                raise explained from e
            raise
        return self._all_opened(meta, rows)

    def _changed(self, table):
        batch.clear()
        handle = current()
        if handle is not None:
            handle.changes.add(table)
        elif self._cache:
            self._cache.invalidate({table})

    # SQL by hand

    @overload
    async def sql(self, statement: Template, *, allow_all: bool = False) -> list[Never]: ...
    @overload
    async def sql[T](self, statement: Template, into: type[T], *, allow_all: bool = False) -> list[T]: ...
    async def sql(self, statement: Template, into: type | None = None, *, allow_all: bool = False) -> list:
        """Runs a statement that you write yourself, as a t-string:

            await db.sql(t"SELECT * FROM {Order} WHERE {Order.quantity} > {least}", Order)

        A value in braces is sent next to the SQL and never becomes part of it.
        Models and their columns become names. Another t-string is put in. A
        plain text or an f-string is refused, because nobody could see any more
        which part of it came from outside.

        Every row is an object of `into`: a Model, or a dataclass whose fields
        have the names of the columns. Only a write without RETURNING needs no
        class, because it gives no rows. Set allow_all=True explicitly for an
        UPDATE or DELETE without a WHERE clause.
        """
        return await self._handwritten(statement, into, allow_all, admin=False)

    async def _dicts(self, statement: Template, *, allow_all: bool = False) -> list[dict[str, Any]]:
        """`sql` for the framework itself, where the columns are not known before. Each row is a dict."""
        return await self._handwritten(statement, None, allow_all, admin=False, dicts=True)

    async def admin_sql(self, statement: Template, into: type | None = None, *, allow_all: bool = False) -> list:
        """Run an audited admin query with db:admin permission and an enabled database."""
        req = batch.request()
        caller = req.caller if req and not req.public else None
        result = "denied"
        try:
            if not self._admin_sql or caller is None or "db:admin" not in caller.permissions:
                raise Forbidden("Admin SQL requires db:admin and an enabled database")
            result = "failed"
            rows = await self._handwritten(statement, into, allow_all, admin=True, dicts=True)
            result = "ok"
            return rows
        finally:
            logging.getLogger("vector2.audit").warning(
                "admin_sql route=%r user=%r tenant=%r result=%s",
                req.where if req else None, caller.user_id if caller else None,
                caller.tenant if caller else None, result,
            )

    async def _handwritten(self, statement, into, allow_all, *, admin=False, dicts=False):
        if type(allow_all) is not bool:
            raise TypeError("allow_all must be True or False")
        values: list[Any] = []
        text = _written(statement, _places(values))
        hint = _raw_update_hint(text)
        try:
            prepared, columns, references, gives_rows = _native.guarded_columns(text, allow_all, admin)
        except ValueError as error:
            if str(error) != "SQL statement rejected by the guard":
                raise DatabaseError(f"SQL guard refused the statement. {error}{hint}") from None
            raise DatabaseError(
                "SQL guard refused the statement. Use only SELECT, INSERT, UPDATE or DELETE "
                "with permitted functions and a WHERE clause for updates and deletes." + hint
            ) from None
        if gives_rows and into is None and not dicts:
            raise TypeError(NO_CLASS)
        try:
            await check_sql(self, text)
        except Forbidden as error:
            raise Forbidden(f"{error}{hint}") from None
        _plain_class(into)
        reader = None if into is None else self._reader(into)
        try:
            if columns and current() is None:
                async with self.transaction():
                    rows, _ = await self._run(text, values, reader, by_hand=True, column_checks=columns)
            else:
                rows, _ = await self._run(
                    prepared or text, values, reader, by_hand=True, column_checks=columns or None
                )
        except DatabaseError as error:
            batch.clear()
            if references and error.code in ("42703", "42P01"):
                raise DatabaseError(
                    f"SQL guard could not resolve the referenced columns: {references}. "
                    "Use a column declared on the referenced table, or list and name the subquery columns.",
                    error.code,
                ) from None
            raise
        except BaseException:
            batch.clear()
            raise
        self._changed(None)
        return rows

    async def create_tables(self, *models: type[Model]) -> None:
        """Makes the tables of these models. They must not exist. This is for
        tests. Use vector db migrate for application databases."""
        for statement in create_sql(models):
            await self._run(statement, [])
            self._changed(None)

    def _reader(self, cls: type) -> _native.Reader:
        if cls not in self._readers:
            if not dataclasses.is_dataclass(cls):
                raise TypeError(f"{cls!r} is not a dataclass")
            shape = shape_of(cls, cls.__name__)
            self._readers[cls] = _native.Reader(cls, list(shape.fields), False)
        return self._readers[cls]

    async def _read(self, sql, values, reader=None):
        req = batch.request()
        if self._replicas and req and req.replica and current() is None and not is_unscoped():
            replica = self._replicas.pick()
            if replica:
                try:
                    return await replica._run(sql, values, reader)
                except Contended as error:
                    if error.sqlstate != "40001":
                        raise
                except (DatabaseDown, PoolTimeout):
                    pass
        return await self._run(sql, values, reader)

    async def _run(
        self,
        sql: str,
        values: list[Any],
        reader: _native.Reader | None = None,
        *,
        by_hand: bool = False,
        alone: bool = False,
        internal: bool = False,
        column_checks: list[str] | None = None,
    ) -> tuple[list, int]:
        handle = None if alone else current()
        tx = None if handle is None else handle.tx
        first = tx is not None and not by_hand and sql.startswith("SELECT ") and tx.starts_here(handle, self)
        tx_id = None if tx is None or first else await tx.enter(handle, self)
        future = asyncio.get_running_loop().create_future()
        started = time.perf_counter()
        affected = None
        try:
            if not internal:
                observe("postgres", sql, raw=by_hand)
            with pulse._during("database"):
                if first:
                    ticket = tx.start_with(sql, values, reader, future)
                elif column_checks is None:
                    ticket = self._native.run(sql, values, by_hand, future, reader, tx_id)
                else:
                    ticket = self._native.run(sql, values, by_hand, future, reader, tx_id, column_checks)
                rows, changed = await future
            affected = len(rows) or changed
            return rows, changed
        except asyncio.CancelledError:
            self._native.cancel(ticket)
            if tx is not None:
                tx.give_up()
            raise
        except BaseException as e:
            if tx is not None:
                tx.failed = True
                # The server ended the session of a transaction that ran too long.
                took = time.monotonic() - tx.started
                if isinstance(e, DatabaseDown) and took >= self.transaction_timeout:
                    limit = f"{self.transaction_timeout:g}"
                    raise DeadlineExceeded(f"the transaction ran longer than {limit} s") from e
            raise
        finally:
            if not internal:
                if time.perf_counter() - started >= 0.1:
                    pulse._event("slow_query")
                req = batch.request()
                route = req.where if req else tx.where if tx else "<outside>"
                self._monitor.record(sql, route, started, affected)

    # Idempotency keys

    async def _claim(self, tenant: str, route: str, key: str, digest: str, legacy: str) -> Any:
        """The stored answer of a request with this key, or None when this
        request is the first. Then the transaction holds the key. A key stored
        before the canonical digest has the `legacy` digest, and still matches it."""
        whole = "\x1f".join((tenant, route, key))
        rows, _ = await self._run("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 2020))", [whole])
        if not rows[0]["pg_try_advisory_xact_lock"]:
            raise Conflict("a request with this Idempotency-Key is still running")
        # The key is claimed first. A row that this transaction cannot see yet,
        # under repeatable read or serializable, is a serialization failure:
        # the command runs again with a new snapshot and finds the answer.
        rows, _ = await self._run(
            f"INSERT INTO {KEYS} AS k (tenant, route, key, digest) VALUES ($1, $2, $3, $4) "
            f"ON CONFLICT (tenant, route, key) DO UPDATE SET digest = EXCLUDED.digest, "
            f"answer = NULL, made = now() WHERE k.made <= now() - interval '{KEY_HOURS} hours' "
            f"RETURNING 1 AS mine",
            [tenant, route, key, digest],
        )
        if rows:
            return None  # new, or its old answer was too old
        rows, _ = await self._run(
            f"SELECT digest, answer FROM {KEYS} WHERE tenant = $1 AND route = $2 AND key = $3",
            [tenant, route, key],
        )
        row = rows[0]
        if row["digest"] not in (digest, legacy):
            raise KeyReused("this Idempotency-Key was used for another request")
        if row["answer"] is None:
            raise Conflict("a request with this Idempotency-Key is still running")
        json.loads(row["answer"])  # stored by us, but checked before it goes out
        return _native.stored_json(row["answer"])

    async def _remember(self, tenant: str, route: str, key: str, answer: str) -> None:
        await self._run(
            f"UPDATE {KEYS} SET answer = $4 WHERE tenant = $1 AND route = $2 AND key = $3",
            [tenant, route, key, answer],
        )


@contextlib.asynccontextmanager
async def open_db(settings: DatabaseSettings, folder: Path = Path()) -> AsyncIterator[Db]:
    """Connects, and closes everything at the end. `kind` other than
    PostgreSQL selects an adapter from `vector2.data.port`."""
    if settings.kind != "postgres":
        from vector2.data.port import open_port
        async with open_port(settings, folder) as port:
            _take_keys(port, settings)
            yield port
        return
    async with _connect(settings, folder) as db:
        _take_keys(db, settings)
        if settings.replicas:
            from vector2.data.replica import routing
            async with routing(db, settings, folder, _connect):
                yield db
        else:
            yield db


@contextlib.asynccontextmanager
async def _connect(settings, folder, read_only=False):
    given = {field.name: getattr(settings, field.name) for field in dataclasses.fields(settings)}
    for name in ("transaction_timeout", "long_transaction", "cache_entries", "cache_bytes", "cache_max_ttl",
                 "replicas", "replica_max_lag", "allow_admin_sql", "encryption_key", "old_encryption_keys"):
        del given[name]
    given["read_only"] = read_only
    given["password"] = settings.password.reveal() if settings.password else None
    given["tls"] = settings.tls != "off"
    given["ca"] = folder / settings.ca if settings.ca else None
    try:
        native = _native.Database(given, _standby_failure if read_only else _failure, _MAKERS)
    except DatabaseDown as e:
        raise StartupError(e.__notes__[0]) from None
    loop = asyncio.get_running_loop()
    osfs.check_selector_loop(loop)
    loop.add_reader(native.fileno(), native.drain)
    watcher = None
    cache = None
    try:
        db = Db(native, read_only=read_only)
        db._admin_sql = settings.allow_admin_sql and not read_only
        watcher = asyncio.create_task(db._monitor.watch(settings.long_transaction))
        cache = db._cache = QueryCache(settings)
        db.transaction_timeout = settings.transaction_timeout
        db.long_transaction = settings.long_transaction
        if read_only:
            yield db
            return
        try:
            # Better now than at the first request.
            await db._run("SELECT 1", [])
        except DatabaseDown as e:
            raise StartupError(e.__notes__[0]) from None
        yield db
    finally:
        try:
            if cache is not None:
                await cache.aclose()
            if watcher:
                watcher.cancel()
                await asyncio.gather(watcher, return_exceptions=True)
        finally:
            loop.remove_reader(native.fileno())
            native.close()


def _standby_failure(kind, code, message, constraint):
    # The monitor logs transitions, not a warning on every connection attempt.
    if kind in ("connect", "lost"):
        return DatabaseDown("standby unavailable, check replica health")
    return _failure(kind, code, message, constraint)


def _failure(kind: str, code: str | None, message: str, constraint: str | None) -> Exception:
    """Called by the engine. Clients see the text of a `VectorError`, so the
    reason only goes to the log."""
    match kind:
        case "pool_timeout":
            return PoolTimeout("the database is busy, try again")
        case "timeout":
            return DeadlineExceeded("the answer took too long")
        case "connect" | "lost":
            log.warning("%s", message)
            error = DatabaseDown("the database cannot be reached, try again")
            error.add_note(message)
            return error
        case "ended":
            return DatabaseError(
                "the transaction has ended. A task that outlives its command cannot use it"
            )
        case "refused" if code in ("40001", "40P01"):
            error = Contended("another request changed the same data at the same time, try again")
            error.sqlstate = code
            error.add_note(message)
            return error
        case "refused" if code == "55P03":
            return Conflict("another request holds a lock on this data, try again")
        case _:
            return DatabaseError(message, code, constraint)


def _unique_key(meta: Meta, columns: tuple[Column, ...]) -> tuple[str, ...]:
    """The database columns of the unique key that stands on exactly these fields."""
    if columns and all(isinstance(column, Column) and column.model is meta.cls for column in columns):
        wanted = {column.name for column in columns}
        for fields, declared in meta.unique_keys.items():
            if set(declared) == wanted:
                return fields
    raise TypeError(
        f"save_by needs the columns of one unique key of {meta.cls.__name__}, not {list(columns)!r}. "
        "Declare Unique() on the field or unique=[(...)] on the model"
    )


def _kind(column: Column) -> str:
    return next(field.shape.kind for field in meta_of(column.model)._read[0] if field.name == column.name)


def _take_keys(db: "Db", settings: DatabaseSettings) -> None:
    if settings.encryption_key is not None or settings.old_encryption_keys is not None:
        from vector2.data.crypt import keys_of

        db._keys = keys_of(settings)


def _plain_class(into: type | None) -> None:
    """A row read by hand is not opened, so it must not look like an opened one."""
    meta = vars(into).get("__vector_model__") if isinstance(into, type) else None
    if meta is not None and meta.encrypted:
        raise TypeError(f"db.sql cannot open the Encrypted() fields of {into.__name__}. Read them with db.all")


def _need_transaction(what: str) -> None:
    handle = current()
    if handle is None or handle.tx.ended:
        raise TypeError(
            f"{what} needs a transaction, else the lock ends at once. "
            "Use it in a @command or in `async with db.transaction():`"
        )


def _explained(error: DatabaseError, meta: Meta) -> Exception | None:
    """What a broken rule of the table means for the client."""
    rules, taken = explanations(meta)
    unique = error.code == "23505"
    for name, status, message in rules:
        if (status == 409) == unique and error.constraint == name:
            return Conflict(message) if unique else Invalid(message)
    return Conflict(taken) if unique else None


def explanations(meta: Meta) -> tuple[list[tuple[str, int, str]], str]:
    """Each rule of the table that the client may break, as (constraint, status,
    message), and the answer to a duplicate of another rule. A 409 rule counts
    only for a duplicate (23505), the first that fits wins. The engine reads the
    same list for the rows it writes without Python (`Explain` in v2-db)."""
    rules: list[tuple[str, int, str]] = []
    for fields, columns in meta.unique_keys.items():
        rules.append((constraint(meta.table, fields, "key"), 409, f"this {' and '.join(columns)} is already taken"))
    for columns in (*((name,) for name in meta.columns), *meta.unique):
        rules.append((constraint(meta.table, columns, "key"), 409, f"this {' and '.join(columns)} is already taken"))
    for column in meta.columns.values():
        if column.ref:
            rules.append((constraint(meta.table, (column.name,), "fkey"), 400,
                          f"{column.name}: there is no such {meta.target(column).cls.__name__}"))
        rules.append((constraint(meta.table, (column.name,), "check"), 400, f"{column.name}: the value is not allowed"))
    return rules, f"this {meta.cls.__name__} exists already"


def counted(select: Select[Any], conditions: tuple[Any, ...]) -> tuple[Select[Any], tuple[Condition, ...]]:
    """The checks of `counts`, the same for every database."""
    if select.locking:
        raise TypeError("counts() takes no lock. Lock the rows with db.all(...)")
    if not 1 <= len(conditions) <= MOST_COUNTS:
        raise TypeError(f"counts() takes 1 to {MOST_COUNTS} conditions. For one number use db.count(...)")
    return select, Select(select.model).where(*conditions).conditions


def _select[M: Model](select: Select[M] | type[M]) -> Select[M]:
    if not isinstance(select, Select):
        return Select(meta_of(select).cls)
    if select.size is not None or select.filters or select.shown or select.action is not None:
        raise TypeError(
            "a query with .page(), .filter() or .only() is a route, the engine serves it. "
            "Leave them out to read the rows in code"
        )
    return select


def _scoped_select[M: Model](select: Select[M], meta: Meta, tenant: str | None) -> Select[M]:
    conditions = select.conditions
    if meta.soft_name and hides_deleted():
        conditions += (getattr(meta.cls, meta.soft_name) == None,)  # noqa: E711 (renders IS NULL)
    if tenant is not None:
        conditions += (getattr(meta.cls, meta.tenant_name) == tenant,)
    return select if conditions is select.conditions else select._changed(conditions=conditions)


def _tenant_and(meta: Meta, tenant: str | None, values: list[Any]) -> str:
    sql = ""
    if tenant is not None:
        values.append(tenant)
        sql = f" AND {quoted(meta.tenant_name)} = ${len(values)}"
    if meta.soft_name and hides_deleted():
        sql += f" AND {quoted(meta.soft_name)} IS NULL"
    return sql


NO_CLASS = (
    'say which class the rows are: db.sql(t"SELECT ...", Order). Use a Model, or a @dataclass '
    "whose fields have the names of the columns. Only a write without RETURNING needs none"
)

TENANT_HINT = (
    "Caller.tenant works only in a page. In db.sql write the tenant as a value: "
    "take caller: Caller in the route and write {caller.tenant}"
)


def set_many_checks(model: type[Model], column: Column, values: dict, keep_version: bool) -> Meta:
    """The rules of `set_many`, the same for every database. Returns the model's meta."""
    meta = meta_of(model)
    if column.model is not model:
        raise TypeError(f"{column!r} does not belong to {model.__name__}")
    if column.name in (meta.key.name, meta.tenant_name, meta.version_name):
        raise Invalid(f"{column.name}: set_many cannot change the key, the tenant or the version")
    field = meta.columns[column.name]
    if field.ref and meta.target(field).tenant_name:
        raise Invalid(f"{column.name}: use db.update() to set a tenant reference")
    if meta.version_name and not keep_version:
        raise TypeError(
            f"{meta.cls.__name__} has a version. Say keep_version=True to set these rows without "
            "a new version, which readers that saw the old version will not notice"
        )
    if not values:
        raise TypeError("say what to set: db.set_many(Item, Item.position, {id: 1})")
    if len(values) > SET_MANY_LIMIT:
        raise Invalid(f"set_many changes up to {SET_MANY_LIMIT} rows at a time. Split the dict")
    return meta


def in_lock_order(values: dict[object, Any]) -> list[tuple[object, Any]]:
    """The same order in every call, so two calls on the same rows wait and do not deadlock."""
    return sorted(values.items(), key=lambda item: str(item[0]))


def _raw_update_hint(text: str) -> str:
    """What to write instead of a raw UPDATE with SET, which the models do not check."""
    if re.match(r"\s*UPDATE\b", text, re.IGNORECASE) and re.search(r"\bSET\b", text, re.IGNORECASE):
        return (" A raw UPDATE with SET changes columns the models do not check. "
                "Write db.update(row, field=value), or db.change(Model, key, Model.field.increment()).")
    return ""


async def counts_apart(db: Db, ref: Column, key: object, conditions: tuple[Any, ...]) -> list[int]:
    """`counts_of` in two steps, for the other databases."""
    await db.get(root_of(ref, "counts_of").cls, key)
    return await db.counts(Select(ref.model).where(ref == key), *conditions)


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


def _places(values: list[Any]) -> Place:
    def place(value: Any) -> str:
        if is_tenant(value):
            raise TypeError(TENANT_HINT)
        if value is Given:
            raise TypeError("Given stands for the value of a client. It works only in .filter(name=...)")
        values.append(value)
        return f"${len(values)}"

    return place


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


def _written(statement: object, place: Place) -> str:
    if not isinstance(statement, Template):
        raise TypeError('write the SQL as a t-string: db.sql(t"SELECT ... {value}")')
    parts = []
    for part in statement:
        if not isinstance(part, Interpolation):
            parts.append(part)
            continue
        if part.conversion or part.format_spec:
            raise TypeError(f"{{{part.expression}}}: a value for SQL takes no ! or :")
        value = part.value
        if isinstance(value, Template):
            parts.append(_written(value, place))
        elif isinstance(value, Column):
            parts.append(f"{quoted(meta_of(value.model).table)}.{quoted(value.name)}")
        elif isinstance(value, type):
            parts.append(quoted(meta_of(value).table))
        else:
            parts.append(place(value))
    return "".join(parts)
