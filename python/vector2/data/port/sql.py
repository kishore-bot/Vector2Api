"""The SQL adapters: `Db`'s methods over a DB-API connection.

SQLite and MySQL share this module. The differences are in `Dialect`: the
placeholder, the SQL types, how a transaction starts, and how a driver error
is classified. The app sees the same `Db` methods, so `Repo[T]`, `query(...)`
and `db.sql(t"...")` keep working.

What this adapter does not do: worker cache, read replicas, durable jobs and
events, idempotency keys, admin SQL and migrations. Those raise a clear error.
"""

import asyncio
import contextlib
import dataclasses
import logging
import re
import uuid
from collections.abc import AsyncIterator, Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from string.templatelib import Interpolation, Template
from typing import Any

from vector2.core.errors import (
    Conflict,
    DatabaseError,
    Forbidden,
    Invalid,
    NotFound,
    Unavailable,
    VectorError,
)
from vector2.data import tenant
from vector2.data.database.checks import UNLIMITED, counted, counts_apart, in_lock_order, set_many_checks
from vector2.data.database.conditions import TENANT_HINT
from vector2.data.database.raw_sql import NO_CLASS, _plain_class, _raw_update_hint
from vector2.data.db import Db
lazy from vector2.data.group import Grouping, order_of
from vector2.data.model import Meta, Model, meta_of, quoted
from vector2.data.port import codec, ddl, features, guard, query
from vector2.data.only import filtered
from vector2.data.query_observer import observe
from vector2.data.select import Change, Column, Condition, Select, is_tenant
from vector2.data.soft import hides_deleted, marks_only
from vector2.data.tx import ISOLATIONS, Isolation
from vector2.data.view import View

log = logging.getLogger("vector2")

# The placeholder inside a statement, while it is built. NUL is refused in SQL
# text, so a value can never be confused with the text around it.
_TOKEN = "\x00{}\x00"
# How often a SQLite decimal change re-reads and tries again before it gives up.
_CHANGE_TRIES = 50


class Params:
    """The values of one statement, in the order that their places were made."""

    def __init__(self) -> None:
        self.values: list[Any] = []

    def __call__(self, value: Any) -> str:
        self.values.append(value)
        return _TOKEN.format(len(self.values) - 1)


@dataclass(frozen=True)
class Dialect:
    name: str
    style: str
    # The placeholder that the driver takes, and what a text part must escape.
    marker: str
    escapes_percent: bool
    types: dict[str, str]
    now_default: str
    empty_insert: str
    # Whether the database has row locks with FOR UPDATE.
    locks: bool
    classify: Callable[[BaseException], str]
    begin: Callable[[Isolation | None, bool], list[str]]

    def bind(self, text: str, values: list[Any]) -> tuple[str, list[Any]]:
        """The statement with the driver's placeholders, and the values in order."""
        out: list[str] = []
        bound: list[Any] = []
        position = 0
        while True:
            start = text.find("\x00", position)
            if start < 0:
                break
            end = text.index("\x00", start + 1)
            out.append(self._text(text[position:start]))
            out.append(self.marker)
            bound.append(values[int(text[start + 1:end])])
            position = end + 1
        out.append(self._text(text[position:]))
        return "".join(out), bound

    def _text(self, piece: str) -> str:
        return piece.replace("%", "%%") if self.escapes_percent else piece

    def not_equal(self, name: str, value: str) -> str:
        """Not equal, where either side may be NULL."""
        if self.name == "mysql":
            return f"NOT ({name} <=> {value})"
        return f"{name} IS NOT {value}"


def _hide(meta: Meta, clauses: list[str]) -> None:
    """Adds the soft-delete filter, unless with_deleted() is active. Each query of this adapter uses it."""
    if meta.soft_name and hides_deleted():
        clauses.append(f"{quoted(meta.soft_name)} IS NULL")


def _hidden(meta: Meta) -> str:
    """The same filter as text, for a statement that already has a WHERE."""
    return f" AND {quoted(meta.soft_name)} IS NULL" if meta.soft_name and hides_deleted() else ""


@filtered
class SqlPort(Db):
    """A `Db` over one connection. Statements run one at a time, in a worker
    thread. A transaction holds the connection until it ends, so other tasks
    wait for it; this is simple and correct, but a long transaction blocks the rest."""

    def __init__(self, connection: Any, dialect: Dialect, kind: str):
        # Db.__init__ builds the native PostgreSQL engine. This adapter has none.
        self._connection = connection
        self._dialect = dialect
        self.kind = kind
        self._lock = asyncio.Lock()
        self._holder: asyncio.Task | None = None
        self._read_only = False
        self._savepoints = 0
        self._admin_sql = False
        self._cache = None
        self._replicas = None
        self._readers: dict = {}

    # The connection

    def diagnostics(self) -> dict[str, Any]:
        """What this adapter can report without touching the data."""
        return {"kind": self.kind, "missing": features.ADAPTERS[self.kind].missing()}

    async def ping(self) -> None:
        """Checks that the database answers. Raises Unavailable when it does not."""
        await self._statement("SELECT 1", [])

    async def close(self) -> None:
        await asyncio.to_thread(self._connection.close)

    def _execute(self, text: str, values: list[Any], *, raw: bool = False) -> tuple[list[dict[str, Any]], int, Any]:
        """Runs in a worker thread. Returns the rows, how many changed, and the last key."""
        sql, bound = self._dialect.bind(text, values)
        cursor = self._connection.cursor()
        try:
            observe(self.kind, text, raw=raw)
            cursor.execute(sql, bound)
            names = [column[0] for column in cursor.description] if cursor.description else []
            rows = [dict(zip(names, row, strict=True)) for row in cursor.fetchall()] if names else []
            return rows, cursor.rowcount, cursor.lastrowid
        finally:
            cursor.close()

    async def _statement(
        self, text: str, values: list[Any], *, writes: bool = False, removing: bool = False, raw: bool = False,
    ):
        if writes and self._read_only and self._holder is asyncio.current_task():
            raise DatabaseError("this transaction is read only")
        if self._holder is asyncio.current_task():
            return await self._call(text, values, removing, raw=raw)
        async with self._lock:
            return await self._call(text, values, removing, raw=raw)

    async def _call(self, text: str, values: list[Any], removing: bool, *, raw: bool = False):
        try:
            if raw:
                return await asyncio.to_thread(self._execute, text, values, raw=True)
            return await asyncio.to_thread(self._execute, text, values)
        except VectorError:
            raise
        except Exception as error:
            raise self._error(error, removing) from None

    def _error(self, error: BaseException, removing: bool) -> VectorError:
        kind = self._dialect.classify(error)
        log.warning("%s statement refused (%s): %s", self.kind, kind, type(error).__name__)
        match kind:
            case "duplicate":
                return Conflict("this value is already taken")
            case "reference" if removing:
                return Conflict("this row is still in use by another row")
            case "reference":
                return Invalid("a referenced row does not exist")
            case "rule":
                return Invalid("a value breaks a rule of the table")
            case "busy":
                busy = Conflict("another request changed the same data at the same time, try again")
                busy.busy = True
                return busy
            case "connection":
                return Unavailable("the database cannot be reached, try again")
        return DatabaseError("the database refused the statement. The reason is in the log")

    async def _run(self, sql: str, values: list[Any], reader=None, **options: Any) -> tuple[list, int]:
        """Db's own engine call. The adapters have their own statements, so this
        is only reached by a feature that is missing here."""
        raise DatabaseError(
            f"{features.ADAPTERS[self.kind].label} does not run this PostgreSQL-only feature. "
            "See vector db doctor for what this database lacks"
        )

    # Transactions

    def transaction(self, isolation: Isolation | None = None, *, read_only: bool = False):
        """Everything inside happens together, or not at all. A transaction inside
        another one is a savepoint. With SQLite the isolation is always serializable."""
        if isolation is not None and isolation not in ISOLATIONS:
            raise TypeError(f"isolation must be one of {', '.join(ISOLATIONS)}")
        return self._transaction(isolation, read_only)

    @contextlib.asynccontextmanager
    async def _transaction(self, isolation: Isolation | None, read_only: bool) -> AsyncIterator[None]:
        if self._holder is asyncio.current_task():
            self._savepoints += 1
            name = f"vector2_point_{self._savepoints}"
            await self._statement(f"SAVEPOINT {name}", [])
            try:
                yield
            except BaseException:
                await self._statement(f"ROLLBACK TO SAVEPOINT {name}", [])
                await self._statement(f"RELEASE SAVEPOINT {name}", [])
                raise
            await self._statement(f"RELEASE SAVEPOINT {name}", [])
            return
        async with self._lock:
            self._holder = asyncio.current_task()
            self._read_only = read_only
            try:
                for text in self._dialect.begin(isolation, read_only):
                    await self._call(text, [], False)
                try:
                    yield
                except BaseException:
                    with contextlib.suppress(Exception):
                        await self._call("ROLLBACK", [], False)
                    raise
                await self._call("COMMIT", [], False)
            finally:
                self._holder = None
                self._read_only = False

    def _need_transaction(self, what: str) -> None:
        if self._holder is not asyncio.current_task():
            raise TypeError(f"{what} needs a transaction, else the lock ends at once. "
                            "Use it in a @command or in `async with db.transaction():`")

    # Reading

    def _names(self, meta: Meta) -> str:
        return meta.names

    def _model(self, meta: Meta, row: dict[str, Any]) -> Any:
        return self._opened(meta, meta.cls(**{
            name: codec.from_column(meta.cls, name, column.sql_type, row[name])
            for name, column in meta.columns.items()
        }))

    def _value(self, meta: Meta, name: str, value: Any) -> Any:
        return codec.to_sql(meta.columns[name].sql_type, value, self._dialect.style)

    async def _load_view(self, view: View, key: object) -> Any:
        from vector2.data.port.load import answer
        from vector2.data.port.load_sql import result, statement

        params = Params()
        text = statement(view, key, params, self._dialect.name)
        rows, _, _ = await self._statement(text, params.values)
        return answer(view, result(view, rows))

    async def get[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M:
        found = await self.find(model, key, lock=lock, fresh=fresh)
        if found is None:
            raise NotFound(f"there is no such {model.__name__}")
        return found

    async def find[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M | None:
        meta = meta_of(model)
        scope = tenant.scope(meta)
        params = Params()
        clauses = [f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"]
        if scope is not None:
            clauses.append(f"{quoted(meta.tenant_name)} = {params(scope)}")
        _hide(meta, clauses)
        sql = f"SELECT {self._names(meta)} FROM {quoted(meta.table)} WHERE {' AND '.join(clauses)}"
        if lock:
            self._need_transaction("lock=True")
            features.require(self.kind, "lock_for_update")
            sql += " FOR UPDATE"
        rows, _, _ = await self._statement(sql, params.values)
        return self._model(meta, rows[0]) if rows else None

    def _select_sql(self, select: Select[Any], scope: str | None, params: Params, *, count: bool = False,
                    parts: tuple[Condition, ...] = (), most: int | None = None) -> str:
        meta = meta_of(select.model)
        where = self._where_sql(select, scope, params)
        table = quoted(meta.table)
        if count:
            # MySQL has no FILTER. A CASE without ELSE is NULL, which count() leaves out.
            counts = [
                f'count(CASE WHEN {query.render(part, params, self._dialect.style, self._dialect.not_equal)} THEN 1 END) AS "n{i}"'
                for i, part in enumerate(parts, 1)
            ]
            return f'SELECT {", ".join(['count(*) AS "count"', *counts])} FROM {table}{where}'
        ranks = [query.rank(search, params, self._dialect.style) for search in select.ranked()]
        order = ", ".join(ranks + [
            f"{self._sort_column(meta, sort.column.name)}{' DESC' if sort.down else ''}"
            for sort in select.all_sorts()
        ])
        sql = f"SELECT {self._names(meta)} FROM {table}{where} ORDER BY {order} LIMIT {params(most)}"
        if select.locking:
            features.require(self.kind, "lock_for_update")
            self._need_transaction(".lock()")
            sql += f" {select.locking}"
        return sql

    def _where_sql(self, select: Select[Any], scope: str | None, params: Params) -> str:
        meta = meta_of(select.model)
        clauses = [query.render(c, params, self._dialect.style, self._dialect.not_equal) for c in select.conditions]
        if scope is not None:
            clauses.append(f"{quoted(meta.tenant_name)} = {params(scope)}")
        _hide(meta, clauses)
        return f" WHERE {' AND '.join(clauses)}" if clauses else ""

    async def _grouped(self, select: Select[Any], grouping: Grouping) -> list[dict[str, Any]]:
        meta = meta_of(select.model)
        params = Params()
        # On SQLite a decimal is text: it is grouped, sorted and added up through our own functions.
        texts = {
            name for name, column in meta.columns.items()
            if self._dialect.name == "sqlite" and column.sql_type == "numeric"
        }

        def key(name: str) -> str:
            return f"vector2_sort({quoted(name)})" if name in texts else quoted(name)

        names = [
            f'{f"min({quoted(name)})" if name in texts else quoted(name)} AS "g{i}"'
            for i, name in enumerate(grouping.by)
        ]
        for i, (function, column) in enumerate(grouping.parts):
            if column in texts and function != "count":
                function = f"vector2_{function}"
            names.append(f'{function}({"*" if column is None else quoted(column)}) AS "a{i}"')
        where = self._where_sql(select, tenant.scope(meta), params)
        sql = f"SELECT {', '.join(names)} FROM {quoted(meta.table)}{where}"
        if grouping.by:
            order = (f"{key(name)}{' DESC' if down else ''}" for name, down in order_of(select, grouping))
            sql += f" GROUP BY {', '.join(map(key, grouping.by))} ORDER BY {', '.join(order)}"
        rows, _, _ = await self._statement(f"{sql} LIMIT {params(grouping.rows)}", params.values)
        return rows

    async def all[M: Model](self, select: Select[M] | type[M], *, cache: str | float | None = None) -> list[M]:
        select = _select(select)
        if cache is not None:
            raise DatabaseError(f"{self.kind} has no worker cache. Remove cache=")
        meta = meta_of(select.model)
        params = Params()
        sql = self._select_sql(select, tenant.scope(meta), params, most=select.most or UNLIMITED + 1)
        rows, _, _ = await self._statement(sql, params.values)
        if select.most is None and len(rows) > UNLIMITED:
            raise DatabaseError(
                f"a query for {select.model.__name__} found more than {UNLIMITED} rows. "
                "Add .limit(...) and read them in parts"
            )
        return [self._model(meta, row) for row in rows]

    async def first[M: Model](self, select: Select[M] | type[M]) -> M | None:
        select = _select(select)
        meta = meta_of(select.model)
        params = Params()
        sql = self._select_sql(select, tenant.scope(meta), params, most=1)
        rows, _, _ = await self._statement(sql, params.values)
        return self._model(meta, rows[0]) if rows else None

    async def count(self, select: Select[Any] | type[Model]) -> int:
        select = _select(select)
        if select.locking:
            raise TypeError("count() takes no lock. Lock the rows with db.all(...)")
        meta = meta_of(select.model)
        params = Params()
        sql = self._select_sql(select, tenant.scope(meta), params, count=True)
        rows, _, _ = await self._statement(sql, params.values)
        return rows[0]["count"]

    async def counts(self, select: Select[Any] | type[Model], *conditions: Condition | bool) -> list[int]:
        select, parts = counted(_select(select), conditions)
        meta = meta_of(select.model)
        params = Params()
        sql = self._select_sql(select, tenant.scope(meta), params, count=True, parts=parts)
        rows, _, _ = await self._statement(sql, params.values)
        return list(rows[0].values())

    async def counts_of(self, ref: Column, key: object, *conditions: Condition | bool) -> list[int]:
        return await counts_apart(self, ref, key, conditions)

    async def _add_rows(self, rows: list[Any]) -> list[Any]:
        return [await self.add(row) for row in rows]

    # Writing

    async def _check_references(self, meta: Meta, values: dict[str, Any], row_tenant: str | None) -> None:
        """A Ref must point at a row that exists and is not soft-deleted. For a
        tenant model the row must be in the same tenant. Missing: NotFound for a
        tenant target, Invalid for a global one."""
        for name, value in values.items():
            column = meta.columns[name]
            if not column.ref or value is None:
                continue
            target = meta.target(column)
            if target.tenant_name and row_tenant is None:
                raise NotFound(f"there is no such {target.cls.__name__}")
            params = Params()
            clauses = [f"{quoted(target.key.name)} = {params(self._value(target, target.key.name, value))}"]
            if target.tenant_name:
                clauses.append(f"{quoted(target.tenant_name)} = {params(row_tenant)}")
            sql = f"SELECT 1 FROM {quoted(target.table)} WHERE {' AND '.join(clauses)}"
            rows, _, _ = await self._statement(sql, params.values)
            if not rows:
                if target.tenant_name:
                    raise NotFound(f"there is no such {target.cls.__name__}")
                raise Invalid("a referenced row does not exist")

    async def _fetch(self, meta: Meta, key: Any, scope: str | None) -> Any:
        params = Params()
        clauses = [f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"]
        if scope is not None:
            clauses.append(f"{quoted(meta.tenant_name)} = {params(scope)}")
        _hide(meta, clauses)
        sql = f"SELECT {self._names(meta)} FROM {quoted(meta.table)} WHERE {' AND '.join(clauses)}"
        rows, _, _ = await self._statement(sql, params.values)
        if not rows:
            raise NotFound(f"there is no such {meta.cls.__name__}")
        return self._model(meta, rows[0])

    async def _exists(self, meta: Meta, key: Any, scope: str | None) -> bool:
        params = Params()
        clauses = [f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"]
        if scope is not None:
            clauses.append(f"{quoted(meta.tenant_name)} = {params(scope)}")
        _hide(meta, clauses)
        sql = f"SELECT 1 FROM {quoted(meta.table)} WHERE {' AND '.join(clauses)}"
        rows, _, _ = await self._statement(sql, params.values)
        return bool(rows)

    async def _missing(self, meta: Meta, key: Any, scope: str | None) -> Exception:
        if meta.version_name and await self._exists(meta, key, scope):
            return Conflict(
                f"this {meta.cls.__name__} was changed by somebody else since it was read. Read it again"
            )
        return NotFound(f"there is no such {meta.cls.__name__}")

    def _given(self, meta: Meta, row: Any, scope: str | None) -> dict[str, Any]:
        """The values of a new row. What the database fills in is left out."""
        given: dict[str, Any] = {}
        for column in meta.columns.values():
            value = getattr(row, column.name)
            if column.name == meta.tenant_name and scope is not None:
                if value is not None:
                    raise Invalid(f"{column.name}: leave the tenant field empty to use the caller's tenant")
                value = scope
            if value is None and column.made == "now" and self._dialect.name == "sqlite":
                # SQLite's own default has milliseconds, which would not sort with the other times.
                value = datetime.now(UTC)
            if value is None and column.made:
                if column.sql_type == "uuid":
                    value = uuid.uuid7()
                elif column.sql_type != "text":
                    continue  # the database knows it
            if value is None and not column.nullable:
                raise Invalid(f"{column.name}: is required")
            given[column.name] = value
        return given

    async def add[M: Model](self, row: M) -> M:
        meta = meta_of(type(row))
        given = self._given(meta, row, tenant.scope(meta))
        row_tenant = given.get(meta.tenant_name) if meta.tenant_name else None
        await self._check_references(meta, given, row_tenant)
        given = self._sealed(meta, given, row_tenant, given.get(meta.key.name))
        names = ", ".join(map(quoted, given))
        params = Params()
        places = ", ".join(params(self._value(meta, name, value)) for name, value in given.items())
        into = f"({names}) VALUES ({places})" if given else self._dialect.empty_insert
        sql = f"INSERT INTO {quoted(meta.table)} {into}"
        _, _, last = await self._statement(sql, params.values, writes=True)
        key = given.get(meta.key.name)
        if key is None:
            key = last
        return await self._fetch(meta, key, row_tenant)

    def _in_transaction(self) -> bool:
        return self._holder is asyncio.current_task()

    async def _save_by(self, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any]) -> Any:
        if meta.encrypted:
            return await self._save_in_steps(meta, row, fields, changes, add_first=False)
        if self._dialect.name == "mysql":
            # MySQL's ON DUPLICATE KEY fires on any unique key and takes no WHERE.
            return await self._save_in_steps(meta, row, fields, changes, add_first=True)
        scope = tenant.scope(meta)
        given = self._given(meta, row, scope)
        read = None
        if version := meta.version_name:
            read = given.pop(version, None)
        row_tenant = given.get(meta.tenant_name) if meta.tenant_name else None
        await self._check_references(meta, given, row_tenant)
        table = quoted(meta.table)
        params = Params()
        places = ", ".join(params(self._value(meta, name, value)) for name, value in given.items())
        sets = [f"{quoted(name)} = EXCLUDED.{quoted(name)}" for name in (changes or meta.unique_keys[fields][:1])]
        where = []
        if scope is not None:
            where.append(f"{table}.{quoted(meta.tenant_name)} = {params(scope)}")
        if meta.soft_name and hides_deleted():
            where.append(f"{table}.{quoted(meta.soft_name)} IS NULL")
        if version:
            sets.append(f"{quoted(version)} = {table}.{quoted(version)} + 1")
            if read is not None:
                where.append(f"{table}.{quoted(version)} = {params(read)}")
        sql = (
            f"INSERT INTO {table} ({', '.join(map(quoted, given))}) VALUES ({places}) "
            f"ON CONFLICT ({', '.join(map(quoted, fields))}) DO UPDATE SET {', '.join(sets)}"
            f"{' WHERE ' + ' AND '.join(where) if where else ''} RETURNING {self._names(meta)}"
        )
        rows, _, _ = await self._statement(sql, params.values, writes=True)
        if not rows:
            raise Conflict(f"this {meta.cls.__name__} could not be saved: it was changed or deleted meanwhile")
        return self._model(meta, rows[0])

    async def update[M: Model](self, row: M, **changes: Any) -> M:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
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
        key = getattr(row, meta.key.name)
        if key is None:
            raise TypeError(f"this {meta.cls.__name__} is not stored yet. Use what db.add returns")
        row_tenant = scope if scope is not None else (getattr(row, meta.tenant_name) if meta.tenant_name else None)
        await self._check_references(meta, changes, row_tenant)
        stored = self._sealed(meta, changes, row_tenant, key)
        params = Params()
        sets = [f"{quoted(name)} = {params(self._value(meta, name, value))}" for name, value in stored.items()]
        if version := meta.version_name:
            sets.append(f"{quoted(version)} = {quoted(version)} + 1")
        where = f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"
        if scope is not None:
            where += f" AND {quoted(meta.tenant_name)} = {params(scope)}"
        if version:
            where += f" AND {quoted(version)} = {params(self._value(meta, version, getattr(row, version)))}"
        where += _hidden(meta)
        sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)} WHERE {where}"
        _, changed, _ = await self._statement(sql, params.values, writes=True)
        if changed == 0:
            raise await self._missing(meta, key, scope)
        return await self._fetch(meta, key, scope)

    async def set_many[M: Model](
        self, model: type[M], column: Column, values: dict[object, Any], *, keep_version: bool = False
    ) -> list[M]:
        """As `Db.set_many`: one transaction, all or none, tenant-safe."""
        meta = set_many_checks(model, column, values, keep_version)
        scope = tenant.scope(meta)
        moved = {}
        async with self.transaction():
            for key, value in in_lock_order(values):
                params = Params()
                value = self._sealed(meta, {column.name: value}, scope, key)[column.name]
                sets = f"{quoted(column.name)} = {params(self._value(meta, column.name, value))}"
                where = f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"
                if scope is not None:
                    where += f" AND {quoted(meta.tenant_name)} = {params(scope)}"
                where += _hidden(meta)
                _, changed, _ = await self._statement(
                    f"UPDATE {quoted(meta.table)} SET {sets} WHERE {where}", params.values, writes=True
                )
                if changed == 0:
                    raise NotFound(f"there is no such {model.__name__} with key {key!r}")
                moved[key] = await self._fetch(meta, key, scope)
        return [moved[key] for key in values]

    def _sort_column(self, meta: Meta, name: str) -> str:
        """A column in ORDER BY. A decimal on SQLite is ordered by its sort key, not its text."""
        if self._dialect.name == "sqlite" and meta.columns[name].sql_type == "numeric":
            return f"vector2_sort({quoted(name)})"
        return quoted(name)

    async def _change_in_code(
        self, model: type[Model], meta: Meta, scope: str | None, key: object, changes: tuple[Change, ...]
    ) -> Model:
        """SQLite, a change that holds a decimal: computed with Decimal, then written only if the row
        still holds the values it was read with. Two writers never both apply to the same value."""
        version = meta.version_name
        for _ in range(_CHANGE_TRIES):
            row = await self._fetch(meta, key, scope)
            moved: dict[str, Any] = {}
            for change in changes:
                name = change.column.name
                current = getattr(row, name)
                if current is None:
                    raise Conflict(f"{name}: not enough left for this change")
                target = codec.exact_move(current, change.by, change.up)
                if change.bound is not None and (target > change.bound if change.up else target < change.bound):
                    # Read just now, so the answer is current: the bound does not hold.
                    raise Conflict(f"{name}: not enough left for this change")
                moved[name] = target
            params = Params()
            sets = [
                f"{quoted(name)} = {params(codec.to_sql(meta.columns[name].sql_type, value, 'sqlite'))}"
                for name, value in moved.items()
            ]
            guards = [f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"]
            for name in moved:
                old = getattr(row, name)
                if meta.columns[name].sql_type == "numeric":
                    guards.append(f"vector2_sort({quoted(name)}) = {params(codec.sort_key(old))}")
                else:
                    guards.append(f"{quoted(name)} = {params(self._value(meta, name, old))}")
            if version:
                sets.append(f"{quoted(version)} = {quoted(version)} + 1")
                guards.append(f"{quoted(version)} = {params(getattr(row, version))}")
            if scope is not None:
                guards.append(f"{quoted(meta.tenant_name)} = {params(scope)}")
            where = " AND ".join(guards) + _hidden(meta)
            sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)} WHERE {where}"
            _, changed, _ = await self._statement(sql, params.values, writes=True)
            if changed:
                return await self._fetch(meta, key, scope)
        raise Conflict("the row kept changing while this change tried to apply. Try again")

    async def change[M: Model](self, model: type[M], key: object, *changes: Change) -> M:
        meta = meta_of(model)
        scope = tenant.scope(meta)
        if not changes:
            raise TypeError("say what to change: db.change(Stock, id, Stock.quantity.decrement(1))")
        if len({change.column.name for change in changes if isinstance(change, Change)}) != len(changes):
            raise TypeError("change each field once")
        if self._dialect.name == "sqlite" and any(
            isinstance(change, Change)
            and change.column.name in meta.columns
            and meta.columns[change.column.name].sql_type == "numeric"
            for change in changes
        ):
            return await self._change_in_code(model, meta, scope, key, changes)
        params = Params()
        sets: list[str] = []
        guards: list[str] = []
        for change in changes:
            if not isinstance(change, Change):
                raise TypeError(f"{change!r} is not a change. Use Stock.quantity.decrement(1)")
            column = change.column
            if column.model is not model:
                raise TypeError(f"{column!r} does not belong to {model.__name__}")
            if column.name == meta.tenant_name:
                raise Invalid(f"{column.name}: the tenant of {meta.cls.__name__} cannot change")
            name = quoted(column.name)
            by = params(change.by)
            sets.append(f"{name} = {name} {'+' if change.up else '-'} {by}")
            if change.bound is not None:
                bound = params(change.bound)
                guards.append(f"{name} + {by} <= {bound}" if change.up else f"{name} - {by} >= {bound}")
        if version := meta.version_name:
            sets.append(f"{quoted(version)} = {quoted(version)} + 1")
        where = " AND ".join([f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}", *guards])
        if scope is not None:
            where += f" AND {quoted(meta.tenant_name)} = {params(scope)}"
        where += _hidden(meta)
        sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)} WHERE {where}"
        _, changed, _ = await self._statement(sql, params.values, writes=True)
        if changed:
            return await self._fetch(meta, key, scope)
        if not await self._exists(meta, key, scope):
            raise NotFound(f"there is no such {model.__name__}")
        names = " and ".join(change.column.name for change in changes if change.bound is not None)
        raise Conflict(f"{names}: not enough left for this change")

    async def delete(self, row: Model) -> None:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        key = getattr(row, meta.key.name)
        if key is None:
            raise TypeError(f"this {meta.cls.__name__} is not stored yet. Use what db.add returns")
        params = Params()
        where = f"{quoted(meta.key.name)} = {params(self._value(meta, meta.key.name, key))}"
        if version := meta.version_name:
            where += f" AND {quoted(version)} = {params(self._value(meta, version, getattr(row, version)))}"
        if scope is not None:
            where += f" AND {quoted(meta.tenant_name)} = {params(scope)}"
        where += _hidden(meta)
        if marks_only(meta) and (soft := meta.soft_name):
            # A soft delete marks the row. Rows that reference it are not touched, as in PostgreSQL.
            stamp = params(self._value(meta, soft, datetime.now(UTC)))
            sets = f"{quoted(soft)} = {stamp}"
            if version := meta.version_name:
                sets += f", {quoted(version)} = {quoted(version)} + 1"
            sql = f"UPDATE {quoted(meta.table)} SET {sets} WHERE {where}"
        else:
            sql = f"DELETE FROM {quoted(meta.table)} WHERE {where}"
        _, changed, _ = await self._statement(sql, params.values, writes=True, removing=True)
        if not changed:
            raise await self._missing(meta, key, scope)

    # SQL by hand

    async def sql(self, statement: Template, into: type | None = None, *, allow_all: bool = False) -> list:
        return await self._handwritten(statement, into, allow_all)

    async def admin_sql(self, statement: Template, into: type | None = None, *, allow_all: bool = False) -> list:
        raise Forbidden(f"admin SQL is for PostgreSQL. {features.ADAPTERS[self.kind].label} has none")

    async def _handwritten(
        self, statement: Template, into: type | None, allow_all: bool, *, admin: bool = False, dicts: bool = False
    ) -> list:
        if type(allow_all) is not bool:
            raise TypeError("allow_all must be True or False")
        params = Params()
        text = self._written(statement, params)
        neutral = _neutral(text)
        hint = _raw_update_hint(neutral)
        try:
            guard.check(neutral, allow_all)
            guard.refuse_tenant_tables(neutral)
        except (DatabaseError, VectorError) as error:
            if not hint:
                raise
            raise type(error)(f"{error}{hint}") from None
        if into is None and not dicts and guard.gives_rows(neutral):
            raise TypeError(NO_CLASS)
        _plain_class(into)
        fields = None if into is None else codec.fields_of(into)
        rows, _, _ = await self._statement(
            text, params.values, writes=not neutral.lstrip().upper().startswith("SELECT"), raw=True,
        )
        if fields is None:
            return rows
        return [codec.into_class(into, fields, row) for row in rows]

    def _written(self, statement: object, params: Params) -> str:
        if not isinstance(statement, Template):
            raise TypeError('write the SQL as a t-string: db.sql(t"SELECT ... {value}")')
        parts: list[str] = []
        for part in statement:
            if not isinstance(part, Interpolation):
                if "\x00" in part:
                    raise DatabaseError("SQL guard refused the statement. NUL is not allowed in SQL")
                parts.append(part)
                continue
            if part.conversion or part.format_spec:
                raise TypeError(f"{{{part.expression}}}: a value for SQL takes no ! or :")
            value = part.value
            if isinstance(value, Template):
                parts.append(self._written(value, params))
            elif isinstance(value, Column):
                parts.append(f"{quoted(meta_of(value.model).table)}.{quoted(value.name)}")
            elif isinstance(value, type):
                parts.append(quoted(meta_of(value).table))
            elif is_tenant(value):
                raise TypeError(TENANT_HINT)
            else:
                parts.append(params(codec.plain(value, self._dialect.style)))
        return "".join(parts)

    async def create_tables(self, *models: type[Model]) -> None:
        """Makes the tables of these models. They must not exist. This is for tests and
        new databases. `vector db migrate` is PostgreSQL only in this release."""
        for statement in ddl.create_statements(models, self._dialect):
            await self._statement(statement, [])


_PLACE = re.compile("\x00\\d+\x00")


def _neutral(text: str) -> str:
    """The statement with each value replaced by a plain word, for the guard."""
    return _PLACE.sub(" 0 ", text)


def _select(select: Select[Any] | type[Model]) -> Select[Any]:
    if not isinstance(select, Select):
        return Select(meta_of(select).cls)
    if select.size is not None or select.filters or select.shown or select.action is not None:
        raise TypeError(
            "a query with .page(), .filter() or .only() is a route, the engine serves it. "
            "Leave them out to read the rows in code"
        )
    return select
