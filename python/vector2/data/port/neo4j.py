"""Neo4j: `Repo[T]`'s methods over nodes and relationships. Install with the `neo4j` extra.

Each table is a label, each column a node property, and a `Ref` field is also a
relationship (type = the field name in upper case) from the node to its target.
Labels, relationship types and property names come only from the model metadata
and are quoted with backticks. Every value is a query parameter. Every query
carries the tenant predicate, and soft delete hides nodes as PostgreSQL does.

Refused, with a clear message: `sql`, `admin_sql`, `lock=True` outside a
transaction, `.lock()`, `cache=`, and `CHECK` rules, which Neo4j does not enforce
here yet. A decimal orders and compares by a hidden sort key (34 significant digits,
exponents from -999 to 999).
"""

import asyncio
import contextlib
import contextvars
import operator
import uuid
from collections.abc import AsyncIterator, Awaitable, Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from vector2.config.settings import DatabaseSettings
from vector2.core.errors import (
    Conflict,
    DatabaseError,
    Invalid,
    NotFound,
    StartupError,
    Unavailable,
)
from vector2.data import tenant
from vector2.data.database.checks import UNLIMITED, counted, counts_apart
from vector2.data.db import Db
lazy from vector2.data.group import Grouping, order_of
from vector2.data.model import Meta, Model, constraint, meta_of
from vector2.data.port import codec, features, rules
from vector2.data.port.known import metas_by_table
from vector2.data.only import filtered
from vector2.data.query_observer import observe
from vector2.data.select import Both, Change, Column, Compare, Condition, In, Like, Not, Search, Select, words_of
from vector2.data.soft import hides_deleted, marks_only
from vector2.data.view import View

_COUNTERS = "vector2_counters"
_LOCK = "vector2_lock"


def sort_name(column: str) -> str:
    """The hidden property that holds a decimal's sort key. It is never a model field."""
    return f"vector2_sort_{column}"


def words_name(column: str) -> str:
    """The hidden property with the words of a Searchable() field."""
    return f"vector2_words_{column}"


def _stored(meta: Any, values: dict[str, Any]) -> dict[str, Any]:
    """Stored properties for `values`. A decimal also gets its sort key, written in the same write."""
    out: dict[str, Any] = {}
    for name, value in values.items():
        column = meta.columns[name]
        out[name] = codec.to_sql(column.sql_type, value, "neo4j")
        if column.sql_type == "numeric":
            out[sort_name(name)] = None if value is None else codec.sort_key(value)
        if column.searchable:
            # The index splits its own way, so it gets the words that a search compares.
            out[words_name(name)] = None if value is None else " ".join(words_of(value))
    return out


_OPS = {">=": operator.ge, "<=": operator.le}
_LIKE = {("%", "%"): "CONTAINS", ("", "%"): "STARTS WITH", ("%", ""): "ENDS WITH"}
_NEO4J_ERRORS = frozenset({"Neo4jError", "DriverError", "IncompleteCommit"})
_UNREACHABLE = frozenset(
    {
        "ServiceUnavailable",
        "SessionExpired",
        "TransientError",
        "DatabaseUnavailable",
        "NotALeader",
        "ConnectionAcquisitionTimeoutError",
    }
)
# The open transaction of this task, if any. Child tasks inherit it, so each
# statement of the transaction takes the lock of `_Open` first.
_OPEN: contextvars.ContextVar[_Open | None] = contextvars.ContextVar(
    "vector2_neo4j_transaction", default=None
)
_Run = Callable[..., Awaitable[list[dict[str, Any]]]]


_COUNTER_CONSTRAINT = f"CREATE CONSTRAINT {_COUNTERS}_name IF NOT EXISTS FOR (n:`{_COUNTERS}`) REQUIRE n.name IS UNIQUE"


def q(name: str) -> str:
    """A label, property or relationship type, quoted with backticks."""
    if not name or "\x00" in name:
        raise Invalid(f"{name!r} is not a usable name")
    return "`" + name.replace("`", "``") + "`"


class _Params:
    """Parameters for one statement. Values never go into the text."""

    def __init__(self) -> None:
        self.values: dict[str, Any] = {}

    def __call__(self, value: Any) -> str:
        name = f"p{len(self.values)}"
        self.values[name] = value
        return f"${name}"


class _Open:
    """One driver transaction. The lock keeps statements of child tasks in order."""

    def __init__(self, tx: Any, read_only: bool) -> None:
        self.tx = tx
        self.read_only = read_only
        self.lock = asyncio.Lock()
        self.closed = False
        self.failed = False


def _names(error: BaseException) -> set[str]:
    return {cls.__name__ for cls in type(error).__mro__}


def _is_driver(error: BaseException) -> bool:
    return bool(_names(error) & _NEO4J_ERRORS)


def _deadlock(error: BaseException) -> bool:
    return "DeadlockDetected" in str(getattr(error, "code", "") or "")


def _translate(error: BaseException, label: str, action: str) -> BaseException:
    """The error the client sees. Errors of this library pass through unchanged."""
    if not _is_driver(error):
        return error
    names = _names(error)
    code = str(getattr(error, "code", "") or "")
    if "IncompleteCommit" in names:
        # The commit may have happened. Do not retry blindly: check the data first.
        return Unavailable(
            "the result of the commit is unknown, because the connection was lost. "
            "Check the data before you write it again"
        )
    if _deadlock(error):
        return Conflict("a deadlock happened, so nothing was saved. Try again")
    if "ConstraintError" in names:
        if action == "delete":
            return Conflict(f"this {label} is still in use")
        return Conflict(f"this {label} exists already")
    if names & _UNREACHABLE:
        return Unavailable("the database cannot be reached, try again")
    return DatabaseError(
        f"Neo4j refused the statement ({code or type(error).__name__}). Check the model and the data"
    )


async def _rollback(tx: Any) -> None:
    with contextlib.suppress(Exception):
        await tx.rollback()


def _runner(open_: _Open) -> _Run:
    async def run(
        cypher: str, params: dict[str, Any] | None = None
    ) -> list[dict[str, Any]]:
        observe("neo4j", cypher)
        result = await open_.tx.run(cypher, params or {})
        return await result.data()

    return run


def _plain(about: Any, column: Any) -> None:
    """Refuses the comparisons that Neo4j cannot answer the way PostgreSQL does."""
    if about.is_json:
        raise TypeError(
            f"{column!r} is stored as JSON, so it cannot be compared. Use a PostgreSQL database for it"
        )


def condition(node: Condition, params: _Params) -> str:
    """The Cypher of one condition, with values as parameters. Pure: no server needed."""
    if isinstance(node, Compare):
        about = node.column.model.__vector_model__.columns[node.column.name]
        _plain(about, node.column)
        prop = f"n.{q(node.column.name)}"
        if node.value is None:
            return f"{prop} IS NULL" if node.sign == "=" else f"{prop} IS NOT NULL"
        if isinstance(node.value, dict | list | tuple | set):
            raise Invalid(
                f"{node.column.name}: a filter takes one value, not a document or a list"
            )
        if about.sql_type == "numeric":
            # The sort key orders and compares as the number does; the text is only stored.
            prop = f"n.{q(sort_name(node.column.name))}"
            value = params(codec.sort_key(node.value))
        else:
            value = params(codec.to_sql(about.sql_type, node.value, "neo4j"))
        if node.sign == "<>" and about.nullable:
            # In Python None is not 5. PostgreSQL keeps such a row, so this one keeps it too.
            return f"({prop} IS NULL OR {prop} <> {value})"
        return f"{prop} {node.sign} {value}"
    if isinstance(node, In):
        about = node.column.model.__vector_model__.columns[node.column.name]
        _plain(about, node.column)
        if not node.values:
            return "false"
        if about.sql_type == "numeric":
            keys = [codec.sort_key(value) for value in node.values]
            return f"n.{q(sort_name(node.column.name))} IN {params(keys)}"
        values = [codec.to_sql(about.sql_type, value, "neo4j") for value in node.values]
        return f"n.{q(node.column.name)} IN {params(values)}"
    if isinstance(node, Like):
        about = node.column.model.__vector_model__.columns[node.column.name]
        _plain(about, node.column)
        operator = _LIKE.get((node.before, node.after))
        if operator is None:
            raise DatabaseError(
                "Neo4j supports contains and starts_with only. Use a PostgreSQL database for other patterns"
            )
        # The text is a value, so % and _ in it are plain characters, as in PostgreSQL's escaped LIKE.
        if node.fold:
            # toLower folds each letter alone (no ß as SS). Both sides are lowered.
            return f"toLower(n.{q(node.column.name)}) {operator} toLower({params(node.text)})"
        return f"n.{q(node.column.name)} {operator} {params(node.text)}"
    if isinstance(node, Search):
        if not node.words:
            return "false"
        # A subquery, so that it stands anywhere a condition may.
        return (
            f"elementId(n) IN COLLECT {{ CALL db.index.fulltext.queryNodes({_search_of(node, params)}) "
            "YIELD node RETURN elementId(node) }"
        )
    if isinstance(node, Both):
        word = "AND" if node.word.upper() == "AND" else "OR"
        return (
            f"({condition(node.left, params)} {word} {condition(node.right, params)})"
        )
    if isinstance(node, Not):
        # Like PostgreSQL's IS NOT TRUE: an unknown result (null) counts as not matching.
        return f"(NOT coalesce({condition(node.inner, params)}, false))"
    raise TypeError(f"{type(node).__name__} is not a condition Neo4j supports")


def _search_index(node: Search) -> str:
    return constraint(node.column.model.__vector_model__.table, (node.column.name,), "search")


def _search_of(node: Search, params: _Params) -> str:
    """The index and the Lucene query. The words are lower case, so none is an operator."""
    return f"{params(_search_index(node))}, {params(' AND '.join(node.words))}"


def _select(select: Select[Any] | type[Model]) -> Select[Any]:
    if not isinstance(select, Select):
        return Select(meta_of(select).cls)
    if (
        select.size is not None
        or select.filters
        or select.shown
        or select.action is not None
    ):
        raise TypeError(
            "a query with .page(), .filter() or .only() is a route. Leave them out to read in code"
        )
    if select.locking:
        raise DatabaseError(
            "Neo4j has no .lock() in this release. Lock with db.get(Model, key, lock=True) in a transaction"
        )
    return select


def _match(meta: Meta, clauses: list[str], var: str = "n") -> str:
    where = f" WHERE {' AND '.join(clauses)}" if clauses else ""
    return f"MATCH ({var}:{q(meta.table)}){where}"


@filtered
class Neo4jPort(Db):
    """`Db`'s methods for Neo4j Community Edition. Only READ COMMITTED is offered."""

    def __init__(self, driver: Any, database: str, timeout: float):
        # Db.__init__ builds the native PostgreSQL engine. This adapter has none.
        self._driver = driver
        self._database = database
        self._timeout = timeout
        self.kind = "neo4j"
        self._admin_sql = False
        self._cache = None
        self._replicas = None
        self._readers: dict = {}
        # Set once the key counter's constraint exists in this process.
        self._counters_ready = False

    # Plumbing

    def _meta(self, model: object) -> Meta:
        return meta_of(model)

    def _session(self, read_only: bool) -> Any:
        return self._driver.session(
            database=self._database,
            default_access_mode="READ" if read_only else "WRITE",
        )

    async def _unit(
        self,
        work: Callable[[_Run], Awaitable[Any]],
        label: str,
        action: str,
        read: bool = False,
    ) -> Any:
        """Runs `work` in its own transaction. A deadlock is retried, because `work` is then the whole unit."""
        for attempt in range(3):
            session = self._session(read)
            try:
                tx = await session.begin_transaction(timeout=self._timeout)
                try:
                    result = await work(_runner(_Open(tx, read)))
                except BaseException:
                    await _rollback(tx)
                    raise
                await tx.commit()
                return result
            except BaseException as error:
                if _deadlock(error) and attempt < 2:
                    await asyncio.sleep(0.05 * (attempt + 1))
                    continue
                if _is_driver(error):
                    raise _translate(error, label, action) from error
                raise
            finally:
                await session.close()
        raise AssertionError("unreachable")

    async def _ambient(
        self,
        open_: _Open,
        work: Callable[[_Run], Awaitable[Any]],
        label: str,
        action: str,
    ) -> Any:
        if open_.closed:
            raise DatabaseError("this transaction is over")
        if open_.failed:
            raise DatabaseError(
                "a statement failed earlier in this transaction, so it will be rolled back. Start it again"
            )
        async with open_.lock:
            try:
                return await work(_runner(open_))
            except BaseException as error:
                if _is_driver(error):
                    open_.failed = True
                    raise _translate(error, label, action) from error
                raise

    async def _exec(
        self,
        work: Callable[[_Run], Awaitable[Any]],
        label: str,
        action: str = "write",
        *,
        read: bool = False,
    ) -> Any:
        open_ = _OPEN.get()
        if open_ is not None:
            return await self._ambient(open_, work, label, action)
        return await self._unit(work, label, action, read)

    def _where(
        self, meta: Meta, var: str, scope: str | None, params: _Params
    ) -> list[str]:
        clauses: list[str] = []
        if scope is not None and meta.tenant_name:
            clauses.append(f"{var}.{q(meta.tenant_name)} = {params(scope)}")
        if meta.soft_name and hides_deleted():
            clauses.append(f"{var}.{q(meta.soft_name)} IS NULL")
        return clauses

    def _key_clause(self, meta: Meta, var: str, key: object, params: _Params) -> str:
        return f"{var}.{q(meta.key.name)} = {params(codec.to_sql(meta.key.sql_type, key, 'neo4j'))}"

    def _model(self, meta: Meta, props: dict[str, Any]) -> Any:
        return self._opened(meta, meta.cls(
            **{
                name: codec.from_column(
                    meta.cls, name, column.sql_type, props.get(name)
                )
                for name, column in meta.columns.items()
            }
        ))

    def _props(self, meta: Meta, values: dict[str, Any]) -> dict[str, Any]:
        """Stored values. A null is not stored at all: a Neo4j property with a null value does not exist."""
        return {
            name: value
            for name, value in _stored(meta, values).items()
            if value is not None
        }

    async def _missing(
        self, run: _Run, meta: Meta, key: object, scope: str | None
    ) -> Exception:
        if meta.version_name:
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            rows = await run(
                f"{_match(meta, clauses)} RETURN count(n) AS found", params.values
            )
            if rows and rows[0]["found"]:
                return Conflict(
                    f"this {meta.cls.__name__} was changed by somebody else since it was read. Read it again"
                )
        return NotFound(f"there is no such {meta.cls.__name__}")

    async def _target(
        self, run: _Run, target: Meta, value: object, tenant_value: str | None
    ) -> str:
        """The node of a Ref's target, in the same tenant. Like PostgreSQL, a soft-deleted target counts."""
        params = _Params()
        clauses = [self._key_clause(target, "t", value, params)]
        if target.tenant_name:
            clauses.append(f"t.{q(target.tenant_name)} = {params(tenant_value)}")
        rows = await run(
            f"MATCH (t:{q(target.table)}) WHERE {' AND '.join(clauses)} RETURN elementId(t) AS id",
            params.values,
        )
        if not rows:
            raise NotFound(f"there is no such {target.cls.__name__}")
        return rows[0]["id"]

    async def _link(self, run: _Run, node_id: str, column: Any, target_id: str) -> None:
        await run(
            f"MATCH (s) WHERE elementId(s) = $source MATCH (t) WHERE elementId(t) = $target "
            f"CREATE (s)-[:{q(column.name.upper())} {{field: $field, on_delete: $on_delete}}]->(t)",
            {
                "source": node_id,
                "target": target_id,
                "field": column.name,
                "on_delete": column.ref.on_delete,
            },
        )

    async def _remove_node(
        self, run: _Run, node_id: str, label: str, scope: str | None
    ) -> None:
        """Deletes a node after its Refs have been dealt with, all checks first, then the writes.

        `restrict` refuses. `set_null` empties the referencing property. `cascade`
        deletes the referencing node, and its own references are dealt with the same way.
        """
        ids = [node_id]
        seen = {node_id}
        queue = [(node_id, label)]
        nulls: dict[tuple[str, str], set[str]] = {}
        while queue:
            current, name = queue.pop()
            rows = await run(
                "MATCH (c)-[r]->(n) WHERE elementId(n) = $id RETURN elementId(c) AS child, labels(c)[0] AS label, "
                "r.on_delete AS on_delete, r.field AS field, properties(c) AS props",
                {"id": current},
            )
            for row in rows:
                if row["on_delete"] == "restrict":
                    raise Conflict(f"this {name} is still in use")
                child = metas_by_table().get(row["label"])
                if child is None:
                    raise DatabaseError(
                        f"a {row['label']} row refers to this row, but its model is not loaded. "
                        "Import the model in this process first"
                    )
                if (
                    scope is not None
                    and child.tenant_name
                    and row["props"].get(child.tenant_name) != scope
                ):
                    raise DatabaseError(
                        "a reference crosses tenants, so the delete is refused"
                    )
                if row["on_delete"] == "set_null":
                    nulls.setdefault((row["label"], row["field"]), set()).add(
                        row["child"]
                    )
                elif row["on_delete"] == "cascade" and row["child"] not in seen:
                    seen.add(row["child"])
                    ids.append(row["child"])
                    queue.append((row["child"], child.cls.__name__))
        for (child_label, field), children in nulls.items():
            left = [child for child in children if child not in seen]
            if left:
                await run(
                    f"MATCH (c:{q(child_label)}) WHERE elementId(c) IN $ids SET c.{q(field)} = null",
                    {"ids": left},
                )
        await run("MATCH ()-[r]->(n) WHERE elementId(n) IN $ids DELETE r", {"ids": ids})
        await run("MATCH (n)-[r]->() WHERE elementId(n) IN $ids DELETE r", {"ids": ids})
        await run("MATCH (n) WHERE elementId(n) IN $ids DELETE n", {"ids": ids})

    def diagnostics(self) -> dict[str, Any]:
        return {"kind": self.kind}

    async def ping(self) -> None:
        try:
            # A plain query on the database: verify_connectivity's keyword form is a preview feature.
            async with self._driver.session(database=self._database) as session:
                result = await session.run("RETURN 1 AS ok")
                await result.consume()
        except Exception:  # noqa: BLE001 - the driver's error classes are imported only in open_neo4j
            raise Unavailable("the database cannot be reached, try again") from None

    async def close(self) -> None:
        await self._driver.close()

    # Transactions

    def transaction(self, isolation: Any = None, *, read_only: bool = False):
        if isolation not in (None, "read committed"):
            raise DatabaseError(
                "Neo4j runs read committed only. Remove isolation=, or use a PostgreSQL database"
            )
        return self._transaction(read_only)

    @contextlib.asynccontextmanager
    async def _transaction(self, read_only: bool) -> AsyncIterator[None]:
        outer = _OPEN.get()
        if outer is not None:
            # Joined: the work belongs to the outer transaction. Neo4j has no savepoints,
            # so a failed inner block fails the whole outer one.
            if outer.closed:
                raise DatabaseError("this transaction is over")
            if read_only != outer.read_only:
                raise DatabaseError(
                    "a transaction inside another one must have the same read_only as the outer one"
                )
            try:
                yield
            except BaseException:
                outer.failed = True
                raise
            return
        session = self._session(read_only)
        try:
            try:
                tx = await session.begin_transaction(timeout=self._timeout)
            except BaseException as error:
                if _is_driver(error):
                    raise _translate(error, "transaction", "write") from error
                raise
            open_ = _Open(tx, read_only)
            token = _OPEN.set(open_)
            try:
                yield
                if open_.failed:
                    raise DatabaseError(
                        "a statement failed inside this transaction, so it was rolled back. Start it again"
                    )
            except BaseException:
                open_.closed = True
                await _rollback(tx)
                raise
            finally:
                _OPEN.reset(token)
            open_.closed = True
            try:
                await tx.commit()
            except BaseException as error:
                if _is_driver(error):
                    raise _translate(error, "transaction", "write") from error
                raise
        finally:
            await session.close()

    # Refused features

    async def sql(
        self, statement: Any, into: type | None = None, *, allow_all: bool = False
    ) -> list:
        raise DatabaseError(
            "Neo4j has no SQL. Use get, find, all, first, count, add, update, change, delete or reach"
        )

    async def set_many(self, model: type, column: Any, values: dict, *, keep_version: bool = False) -> list:
        raise DatabaseError("Neo4j has no set_many. Use update or change for each row")

    async def admin_sql(
        self, statement: Any, into: type | None = None, *, allow_all: bool = False
    ) -> list:
        raise DatabaseError("Neo4j has no SQL. Admin SQL is for PostgreSQL")

    async def _run(
        self, sql: str, values: list[Any], reader=None, **options: Any
    ) -> tuple[list, int]:
        raise DatabaseError(
            "Neo4j has no SQL. This feature needs a PostgreSQL database"
        )

    # Reading

    async def _load_view(self, view: View, key: object) -> Any:
        from vector2.data.port.load import answer
        from vector2.data.port.load_neo4j import statement

        params = _Params()
        text = statement(self, view, key, params)

        async def work(run: _Run):
            return await run(text, params.values)

        rows = await self._exec(work, view.root.cls.__name__, "read", read=True)
        return answer(view, rows[0] if rows else None)

    async def get[M: Model](
        self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False
    ) -> M:
        found = await self.find(model, key, lock=lock, fresh=fresh)
        if found is None:
            raise NotFound(f"there is no such {model.__name__}")
        return found

    async def find[M: Model](
        self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False
    ) -> M | None:
        meta = self._meta(model)
        scope = tenant.scope(meta)
        params = _Params()
        clauses = self._where(meta, "n", scope, params) + [
            self._key_clause(meta, "n", key, params)
        ]
        read = f"{_match(meta, clauses)} RETURN properties(n) AS props"
        lock_cypher = f"{_match(meta, clauses)} SET n.{q(_LOCK)} = true REMOVE n.{q(_LOCK)} WITH n RETURN elementId(n) AS id"
        if lock and _OPEN.get() is None:
            raise DatabaseError(
                "lock=True needs a transaction: async with db.transaction(). The lock lasts until it ends"
            )

        async def work(run: _Run) -> list[dict[str, Any]]:
            if lock:
                # A write takes the node's lock. Only then the read sees the latest committed value.
                await run(lock_cypher, params.values)
            return await run(read, params.values)

        rows = await self._exec(work, meta.cls.__name__, "read", read=not lock)
        return self._model(meta, rows[0]["props"]) if rows else None

    async def all[M: Model](
        self, select: Select[M] | type[M], *, cache: str | float | None = None
    ) -> list[M]:
        if cache is not None:
            raise DatabaseError("Neo4j has no worker cache. Remove cache=")
        select = _select(select)
        meta = self._meta(select.model)
        scope = tenant.scope(meta)
        rows = await self._rows(select, meta, scope, select.most or UNLIMITED + 1)
        if select.most is None and len(rows) > UNLIMITED:
            raise DatabaseError(
                f"a query for {select.model.__name__} found more than {UNLIMITED} rows. "
                "Add .limit(...) and read them in parts"
            )
        return [self._model(meta, props) for props in rows]

    async def first[M: Model](self, select: Select[M] | type[M]) -> M | None:
        select = _select(select)
        meta = self._meta(select.model)
        rows = await self._rows(select, meta, tenant.scope(meta), 1)
        return self._model(meta, rows[0]) if rows else None

    async def _rows(
        self, select: Select[Any], meta: Meta, scope: str | None, most: int
    ) -> list[dict[str, Any]]:
        params = _Params()
        clauses = self._where(meta, "n", scope, params)
        clauses += [condition(node, params) for node in select.conditions]
        order = ", ".join(self._sort(sort) for sort in select.all_sorts())
        match = _match(meta, clauses)
        if ranked := select.ranked():
            # The score comes from the call, so it finds the rows of the first search.
            where = f" WHERE {' AND '.join(clauses)}" if clauses else ""
            match = f"CALL db.index.fulltext.queryNodes({_search_of(ranked[0], params)}) YIELD node AS n, score{where}"
            order = f"score DESC, {order}"
        cypher = f"{match} RETURN properties(n) AS props ORDER BY {order} LIMIT {params(most)}"

        async def work(run: _Run) -> list[dict[str, Any]]:
            return [row["props"] for row in await run(cypher, params.values)]

        return await self._exec(work, meta.cls.__name__, "read", read=True)

    def _sort(self, sort: Any) -> str:
        about = sort.column.model.__vector_model__.columns[sort.column.name]
        _plain(about, sort.column)
        name = (
            sort_name(sort.column.name)
            if about.sql_type == "numeric"
            else sort.column.name
        )
        return f"n.{q(name)}{' DESC' if sort.down else ''}"

    async def count(self, select: Select[Any] | type[Model]) -> int:
        select = _select(select)
        if select.locking:
            raise TypeError("count() takes no lock. Lock the rows with db.all(...)")
        meta = self._meta(select.model)
        params = _Params()
        clauses = self._where(meta, "n", tenant.scope(meta), params)
        clauses += [condition(node, params) for node in select.conditions]
        cypher = f"{_match(meta, clauses)} RETURN count(n) AS count"

        async def work(run: _Run) -> list[dict[str, Any]]:
            return await run(cypher, params.values)

        rows = await self._exec(work, meta.cls.__name__, "read", read=True)
        return int(rows[0]["count"])

    async def counts(self, select: Select[Any] | type[Model], *conditions: Condition | bool) -> list[int]:
        select, parts = counted(_select(select), conditions)
        return [await self.count(select), *[await self.count(select.where(part)) for part in parts]]

    async def counts_of(self, ref: Column, key: object, *conditions: Condition | bool) -> list[int]:
        return await counts_apart(self, ref, key, conditions)

    async def _grouped(self, select: Select[Any], grouping: Grouping) -> list[dict[str, Any]]:
        select = _select(select)
        meta = self._meta(select.model)
        params = _Params()
        clauses = self._where(meta, "n", tenant.scope(meta), params)
        clauses += [condition(node, params) for node in select.conditions]
        decimals = {name for name, column in meta.columns.items() if column.sql_type == "numeric"}
        # A decimal is text here. Its sort key groups and orders it as the number.
        key = lambda name: f"n.{q(sort_name(name) if name in decimals else name)}"  # noqa: E731
        if any(function == "sum" and column in decimals for function, column in grouping.parts):
            features.require(self.kind, "decimal_sum")
        returned = []
        for i, name in enumerate(grouping.by):
            returned.append(f"{key(name)} AS k{i}")
            returned.append(f"head(collect(n.{q(name)})) AS g{i}")
        for i, (function, column) in enumerate(grouping.parts):
            prop = "" if column is None else f"n.{q(column)}"
            if column is None:
                found = "count(*)"
            elif column in decimals and function in ("min", "max"):
                pair = f"CASE WHEN {prop} IS NULL THEN null ELSE [{key(column)}, {prop}] END"
                found = f"{function}({pair})[1]"
            else:
                found = f"{function}({prop})"
            returned.append(f"{found} AS a{i}")
        cypher = f"{_match(meta, clauses)} RETURN {', '.join(returned)}"
        if grouping.by:
            order = (f"k{grouping.by.index(name)}{' DESC' if down else ''}" for name, down in order_of(select, grouping))
            cypher += f" ORDER BY {', '.join(order)}"
        cypher += f" LIMIT {params(grouping.rows)}"

        async def work(run: _Run) -> list[dict[str, Any]]:
            return await run(cypher, params.values)

        return await self._exec(work, meta.cls.__name__, "read", read=True)

    async def _add_rows(self, rows: list[Any]) -> list[Any]:
        return [await self.add(row) for row in rows]

    async def reach[M: Model](
        self, row: Model, model: type[M], *, depth: int = 2, limit: int = 100
    ) -> list[M]:
        """The nodes of `model` reachable from `row` in 1 to `depth` hops, each once, nearest first.

        Every node on the path must be in the tenant of `row` and not soft-deleted.
        Only models this process has used or created are walked; others stop the path.
        """
        if isinstance(depth, bool) or not isinstance(depth, int) or not 1 <= depth <= 5:
            raise Invalid("depth is a whole number from 1 to 5")
        if (
            isinstance(limit, bool)
            or not isinstance(limit, int)
            or not 1 <= limit <= UNLIMITED
        ):
            raise Invalid(f"limit is a whole number from 1 to {UNLIMITED}")
        start = self._meta(type(row))
        target = self._meta(model)
        scope = tenant.scope(start)
        key = getattr(row, start.key.name)
        if key is None:
            raise TypeError(
                f"this {start.cls.__name__} is not stored yet. Use what db.add returns"
            )
        tenant_value = (
            scope
            if scope is not None
            else (getattr(row, start.tenant_name) if start.tenant_name else None)
        )
        params = _Params()
        start_clauses = self._where(start, "s", scope, params) + [
            self._key_clause(start, "s", key, params)
        ]
        predicate = self._path_predicate(params, tenant_value)
        target_clauses = [f"labels(t)[0] = {params(target.table)}"]
        route = (
            f"MATCH (s:{q(start.table)}) WHERE {' AND '.join(start_clauses)} "
            f"MATCH route = (s)-[*1..{depth}]-(t:{q(target.table)}) "
            f"WHERE t <> s AND {' AND '.join(target_clauses)} AND all(x IN nodes(route) WHERE {predicate}) "
            f"WITH t, min(length(route)) AS hops "
            f"RETURN properties(t) AS props, hops AS hops, t.{q(target.key.name)} AS k "
            f"ORDER BY hops, k LIMIT {params(limit)}"
        )
        found_cypher = f"MATCH (s:{q(start.table)}) WHERE {' AND '.join(start_clauses)} RETURN count(s) AS found"

        async def work(run: _Run) -> list[dict[str, Any]]:
            found = await run(found_cypher, params.values)
            if not found or not found[0]["found"]:
                raise NotFound(f"there is no such {start.cls.__name__}")
            return await run(route, params.values)

        rows = await self._exec(work, start.cls.__name__, "read", read=True)
        return [self._model(target, row["props"]) for row in rows]

    def _path_predicate(self, params: _Params, tenant_value: str | None) -> str:
        options = []
        for meta in metas_by_table().values():
            parts = [f"labels(x)[0] = {params(meta.table)}"]
            if meta.tenant_name:
                # Without a tenant value nothing in a tenant model matches. That fails closed.
                parts.append(f"x.{q(meta.tenant_name)} = {params(tenant_value)}")
            if meta.soft_name and hides_deleted():
                parts.append(f"x.{q(meta.soft_name)} IS NULL")
            options.append("(" + " AND ".join(parts) + ")")
        return "(" + " OR ".join(options) + ")" if options else "false"

    # Writing

    async def _next_key(self, meta: Meta) -> int:
        """A bigint key from a counter node. It runs in its own transaction, so gaps are allowed."""
        if not self._counters_ready:
            # Made once per process, outside any transaction: schema changes cannot be in one.
            try:
                async with self._driver.session(database=self._database) as session:
                    result = await session.run(_COUNTER_CONSTRAINT)
                    await result.consume()
            except Exception as error:
                if _is_driver(error):
                    raise _translate(error, meta.cls.__name__, "write") from error
                raise
            self._counters_ready = True
        for attempt in range(3):

            async def work(run: _Run) -> int:
                params = {"name": meta.table}
                await run(
                    f"MERGE (c:{q(_COUNTERS)} {{name: $name}}) ON CREATE SET c.seq = 0",
                    params,
                )
                # Take the lock first, then increment: two writers cannot read the same value.
                await run(
                    f"MATCH (c:{q(_COUNTERS)} {{name: $name}}) SET c.{q(_LOCK)} = true "
                    f"REMOVE c.{q(_LOCK)}",
                    params,
                )
                rows = await run(
                    f"MATCH (c:{q(_COUNTERS)} {{name: $name}}) SET c.seq = c.seq + 1 "
                    "RETURN c.seq AS seq",
                    params,
                )
                return int(rows[0]["seq"])

            try:
                return await self._unit(work, meta.cls.__name__, "write")
            except Conflict:
                if attempt == 2:
                    raise
        raise AssertionError("unreachable")

    def _in_transaction(self) -> bool:
        return _OPEN.get() is not None

    async def _save_by(self, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any]) -> Any:
        # Read first: in Neo4j a refused add would end the transaction around it.
        return await self._save_in_steps(meta, row, fields, changes, add_first=False)

    async def add[M: Model](self, row: M) -> M:
        meta = self._meta(type(row))
        scope = tenant.scope(meta)
        given: dict[str, Any] = {}
        for column in meta.columns.values():
            value = getattr(row, column.name)
            if column.name == meta.tenant_name and scope is not None:
                if value is not None:
                    raise Invalid(
                        f"{column.name}: leave the tenant field empty to use the caller's tenant"
                    )
                value = scope
            if value is None and column.made:
                if column.made == "key" and column.sql_type == "bigint":
                    value = await self._next_key(meta)
                elif column.sql_type == "uuid":
                    value = uuid.uuid7()
                elif column.made == "now":
                    value = datetime.now(UTC)
                elif column.made == "version":
                    value = 1
            if value is None and not column.nullable:
                raise Invalid(f"{column.name}: is required")
            given[column.name] = value
        rules.check_values(meta, given)
        tenant_value = given[meta.tenant_name] if meta.tenant_name else None
        refs = [
            (meta.columns[name], value)
            for name, value in given.items()
            if meta.columns[name].ref and value is not None
        ]
        props = self._props(meta, self._sealed(meta, given, tenant_value, given.get(meta.key.name)))

        async def work(run: _Run) -> list[dict[str, Any]]:
            # Checks first, so a refused add leaves nothing behind.
            targets = [
                (
                    column,
                    await self._target(run, meta.target(column), value, tenant_value),
                )
                for column, value in refs
            ]
            rows = await run(
                f"CREATE (n:{q(meta.table)}) SET n = $props RETURN elementId(n) AS id, properties(n) AS props",
                {"props": props},
            )
            for column, target_id in targets:
                await self._link(run, rows[0]["id"], column, target_id)
            return rows[0]["props"]

        stored = await self._exec(work, meta.cls.__name__, "add")
        return self._model(meta, stored)

    async def update[M: Model](self, row: M, **changes: Any) -> M:
        meta = self._meta(type(row))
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
                raise Invalid(
                    f"{name}: the tenant of {meta.cls.__name__} cannot change"
                )
        rules.check_values(meta, changes)
        key = getattr(row, meta.key.name)
        if key is None:
            raise TypeError(
                f"this {meta.cls.__name__} is not stored yet. Use what db.add returns"
            )
        row_tenant = (
            scope
            if scope is not None
            else (getattr(row, meta.tenant_name) if meta.tenant_name else None)
        )
        refs = [
            (meta.columns[name], value)
            for name, value in changes.items()
            if meta.columns[name].ref
        ]
        sets_values = _stored(meta, self._sealed(meta, changes, row_tenant, key))
        version = meta.version_name

        async def work(run: _Run) -> list[dict[str, Any]] | None:
            targets = [
                (
                    column,
                    None
                    if value is None
                    else await self._target(
                        run, meta.target(column), value, row_tenant
                    ),
                )
                for column, value in refs
            ]
            # Take the node's write lock first, then compare the version. Neo4j reads in
            # READ COMMITTED, so without the lock two writers could both see the old version.
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            await run(
                f"{_match(meta, clauses)} SET n.{q(_LOCK)} = true REMOVE n.{q(_LOCK)} WITH n "
                "RETURN elementId(n) AS id",
                params.values,
            )
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            if version:
                clauses.append(f"n.{q(version)} = {params(getattr(row, version))}")
            sets = [
                f"n.{q(name)} = {params(value)}" for name, value in sets_values.items()
            ]
            if version:
                sets.append(f"n.{q(version)} = n.{q(version)} + 1")
            rows = await run(
                f"{_match(meta, clauses)} SET {', '.join(sets)} RETURN elementId(n) AS id, properties(n) AS props",
                params.values,
            )
            if not rows:
                raise await self._missing(run, meta, key, scope)
            for column, target_id in targets:
                await run(
                    f"MATCH (s)-[r:{q(column.name.upper())}]->() WHERE elementId(s) = $source DELETE r",
                    {"source": rows[0]["id"]},
                )
                if target_id is not None:
                    await self._link(run, rows[0]["id"], column, target_id)
            return rows

        rows = await self._exec(work, meta.cls.__name__, "write")
        return self._model(meta, rows[0]["props"])

    async def _decimal_change(
        self,
        run: _Run,
        meta: Meta,
        clauses: list[str],
        params: _Params,
        changes: Any,
        version: str | None,
    ) -> list[dict[str, Any]]:
        """A change that holds a decimal. The caller has locked the node in this transaction, so the
        value read here is the value that is really there. The change is computed with Decimal and
        written only if every bound and field rule holds. Otherwise nothing is written and [] comes back."""
        read = await run(
            f"{_match(meta, clauses)} RETURN properties(n) AS props", params.values
        )
        if not read:
            return []
        current = self._model(meta, read[0]["props"])
        values: dict[str, Any] = {}
        for change in changes:
            name = change.column.name
            value = getattr(current, name)
            if value is None:
                return []
            target = codec.exact_move(value, change.by, change.up)
            if change.bound is not None and (
                target > change.bound if change.up else target < change.bound
            ):
                return []
            for op, number in rules.change_window(
                meta.columns[name], change.up, change.by
            ):
                if not _OPS[op](value, number):
                    return []
            values[name] = target
        sets = [
            f"n.{q(name)} = {params(value)}"
            for name, value in _stored(meta, values).items()
        ]
        if version:
            sets.append(f"n.{q(version)} = n.{q(version)} + 1")
        return await run(
            f"{_match(meta, clauses)} SET {', '.join(sets)} RETURN elementId(n) AS id, properties(n) AS props",
            params.values,
        )

    async def change[M: Model](
        self, model: type[M], key: object, *changes: Change
    ) -> M:
        meta = self._meta(model)
        scope = tenant.scope(meta)
        if not changes:
            raise TypeError(
                "say what to change: db.change(Stock, id, Stock.quantity.decrement(1))"
            )
        if len(
            {change.column.name for change in changes if isinstance(change, Change)}
        ) != len(changes):
            raise TypeError("change each field once")
        for change in changes:
            if not isinstance(change, Change):
                raise TypeError(
                    f"{change!r} is not a change. Use Stock.quantity.decrement(1)"
                )
            column = change.column
            if column.model is not model:
                raise TypeError(f"{column!r} does not belong to {model.__name__}")
            if column.name == meta.tenant_name:
                raise Invalid(
                    f"{column.name}: the tenant of {meta.cls.__name__} cannot change"
                )
            field = meta.columns[column.name]
            if field.ref:
                raise Invalid(f"{column.name}: use db.update() to change a reference")
        version = meta.version_name
        decimal_change = any(
            meta.columns[change.column.name].sql_type == "numeric" for change in changes
        )

        async def work(run: _Run) -> list[dict[str, Any]] | None:
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            await run(
                f"{_match(meta, clauses)} SET n.{q(_LOCK)} = true REMOVE n.{q(_LOCK)} WITH n "
                "RETURN elementId(n) AS id",
                params.values,
            )
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            if decimal_change:
                rows = await self._decimal_change(
                    run, meta, clauses, params, changes, version
                )
            else:
                sets = []
                for change in changes:
                    name = q(change.column.name)
                    by = params(change.by)
                    sets.append(f"n.{name} = n.{name} {'+' if change.up else '-'} {by}")
                    for op, number in rules.change_window(
                        meta.columns[change.column.name], change.up, change.by
                    ):
                        # The value after the change must obey the field rules, in this same WHERE.
                        clauses.append(f"n.{name} {op} {params(number)}")
                    if change.bound is not None:
                        bound = params(change.bound)
                        # Checked after the lock, so the bound holds for the value that is really there.
                        clauses.append(
                            f"n.{name} + {by} <= {bound}"
                            if change.up
                            else f"n.{name} - {by} >= {bound}"
                        )
                if version:
                    sets.append(f"n.{q(version)} = n.{q(version)} + 1")
                rows = await run(
                    f"{_match(meta, clauses)} SET {', '.join(sets)} RETURN elementId(n) AS id, properties(n) AS props",
                    params.values,
                )
            if rows:
                return rows
            check = _Params()
            exists = self._where(meta, "n", scope, check) + [
                self._key_clause(meta, "n", key, check)
            ]
            found = await run(
                f"{_match(meta, exists)} RETURN properties(n) AS props", check.values
            )
            if not found:
                raise NotFound(f"there is no such {model.__name__}")
            rules.explain_change(meta, self._model(meta, found[0]["props"]), changes)
            names = " and ".join(
                change.column.name for change in changes if change.bound is not None
            )
            raise Conflict(f"{names}: not enough left for this change")

        rows = await self._exec(work, meta.cls.__name__, "write")
        return self._model(meta, rows[0]["props"])

    async def delete(self, row: Model) -> None:
        meta = self._meta(type(row))
        scope = tenant.scope(meta)
        key = getattr(row, meta.key.name)
        if key is None:
            raise TypeError(
                f"this {meta.cls.__name__} is not stored yet. Use what db.add returns"
            )
        version = meta.version_name

        async def work(run: _Run) -> None:
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            await run(
                f"{_match(meta, clauses)} SET n.{q(_LOCK)} = true REMOVE n.{q(_LOCK)} WITH n "
                "RETURN elementId(n) AS id",
                params.values,
            )
            params = _Params()
            clauses = self._where(meta, "n", scope, params) + [
                self._key_clause(meta, "n", key, params)
            ]
            if version:
                clauses.append(f"n.{q(version)} = {params(getattr(row, version))}")
            if marks_only(meta):
                # A soft delete marks the row. It does not touch the rows that refer to it, as in PostgreSQL.
                stamp = codec.to_sql("timestamptz", datetime.now(UTC), "neo4j")
                sets = [f"n.{q(meta.soft_name)} = {params(stamp)}"]
                if version:
                    sets.append(f"n.{q(version)} = n.{q(version)} + 1")
                rows = await run(
                    f"{_match(meta, clauses)} SET {', '.join(sets)} RETURN elementId(n) AS id",
                    params.values,
                )
                if not rows:
                    raise await self._missing(run, meta, key, scope)
                return
            rows = await run(
                f"{_match(meta, clauses)} RETURN elementId(n) AS id", params.values
            )
            if not rows:
                raise await self._missing(run, meta, key, scope)
            await self._remove_node(run, rows[0]["id"], meta.cls.__name__, scope)

        await self._exec(work, meta.cls.__name__, "delete")

    # Schema

    async def create_tables(self, *models: type[Model]) -> None:
        """Creates the constraints and indexes of these models. Labels appear with their first node."""
        if _OPEN.get() is not None:
            raise DatabaseError(
                "create_tables cannot run inside a transaction on Neo4j"
            )
        statements = [_COUNTER_CONSTRAINT]
        for model in models:
            meta = self._meta(model)
            unique = list(dict.fromkeys([(meta.key.name,), *meta.unique_keys]))
            for fields in unique:
                name = constraint(meta.table, fields, "unique")
                target = (
                    f"n.{q(fields[0])}"
                    if len(fields) == 1
                    else "(" + ", ".join(f"n.{q(f)}" for f in fields) + ")"
                )
                statements.append(
                    f"CREATE CONSTRAINT {q(name)} IF NOT EXISTS FOR (n:{q(meta.table)}) REQUIRE {target} IS UNIQUE"
                )
            groups = [
                (column.name,)
                for column in meta.columns.values()
                if column.index and (column.name,) not in unique
            ]
            groups += [tuple(group) for group in meta.index]
            for fields in dict.fromkeys(groups):
                name = constraint(meta.table, fields, "index")
                props = ", ".join(f"n.{q(f)}" for f in fields)
                statements.append(
                    f"CREATE INDEX {q(name)} IF NOT EXISTS FOR (n:{q(meta.table)}) ON ({props})"
                )
        for model in models:
            meta = self._meta(model)
            for column in meta.columns.values():
                if column.searchable:
                    name = constraint(meta.table, (column.name,), "search")
                    statements.append(
                        f"CREATE FULLTEXT INDEX {q(name)} IF NOT EXISTS FOR (n:{q(meta.table)}) "
                        f"ON EACH [n.{q(words_name(column.name))}]"
                    )
        statements.append("CALL db.awaitIndexes()")
        for statement in statements:
            async with self._driver.session(database=self._database) as session:
                result = await session.run(statement)
                await result.consume()


@contextlib.asynccontextmanager
async def open_neo4j(
    settings: DatabaseSettings, folder: Path = Path()
) -> AsyncIterator[Neo4jPort]:
    """Connects with bolt and closes at the end. The driver is imported only here."""
    try:
        from neo4j import AsyncGraphDatabase, TrustCustomCAs
    except ImportError:
        raise StartupError(
            'Neo4j needs its driver. Install the extra: pip install "vector2api[neo4j]"'
        ) from None
    config: dict[str, Any] = {
        "encrypted": settings.tls != "off",
        "connection_acquisition_timeout": settings.wait,
    }
    if settings.ca:
        config["trusted_certificates"] = TrustCustomCAs(str(folder / settings.ca))
    password = settings.password.reveal() if settings.password else ""
    driver = AsyncGraphDatabase.driver(
        f"bolt://{settings.host}:{settings.port}",
        auth=(settings.user, password),
        **config,
    )
    port = Neo4jPort(driver, settings.name, settings.transaction_timeout)
    try:
        await port.ping()
    except Unavailable:
        await driver.close()
        raise StartupError(
            "Neo4j cannot be reached. Check host, port, user, password and TLS"
        ) from None
    try:
        yield port
    finally:
        await port.close()
