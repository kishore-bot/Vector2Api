"""MongoDB: `Repo[T]`'s methods over documents. Install with the `mongodb` extra.

Each model is a collection, each field a document field. Every query carries
the tenant filter, and the filter is built here from the condition objects of
the models. Values are always wrapped in an operator, so a value that looks like
an operator is only a value. Refused: `$where`, JavaScript, `$expr`, and any
operator outside the short list below. SQL-only features raise a clear error.

Transactions need a replica set (a standalone server has none). `db.transaction()`
keeps one client session in a ContextVar; every read and write inside uses it.
A transaction inside another one joins it. The key counter stays outside, so
generated keys may have gaps. Ref checks read the target; they are not locks.
"""

import asyncio
import contextlib
import contextvars
import re
import time
from collections.abc import AsyncIterator
from dataclasses import dataclass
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
    VectorError,
)
from vector2.data import tenant
from vector2.data.database.checks import UNLIMITED, counted, counts_apart
from vector2.data.db import Db
lazy from vector2.data.group import Grouping, order_of
from vector2.data.model import ColumnMeta, Meta, Model, meta_of
from vector2.data.port import codec, rules
from vector2.data.port.known import every_model as _every_model
from vector2.data.only import filtered
from vector2.data.query_observer import active, observe_mongo
from vector2.data.select import Both, Column, Compare, Condition, In, Like, Not, Select, Search, searches, words_of
from vector2.data.soft import hides_deleted, marks_only
from vector2.data.tx import ISOLATIONS
from vector2.data.view import View

# The only operators a filter may use. Logic operators go at the top or around them.
_COMPARE = {"=": "$eq", "<>": "$ne", "<": "$lt", "<=": "$lte", ">": "$gt", ">=": "$gte"}
_FIELD_OPERATORS = frozenset(
    {"$eq", "$ne", "$lt", "$lte", "$gt", "$gte", "$in", "$regex"}
)
_LOGIC = frozenset({"$and", "$or", "$nor"})
_COUNTERS = "vector2_counters"
# MongoDB error code of a write conflict between two transactions.
_WRITE_CONFLICT = 112
# The transaction of this task: (port, _Txn). Set by db.transaction(), read by every call.
_active: contextvars.ContextVar[tuple[object, _Txn] | None] = contextvars.ContextVar(
    "vector2_mongo_transaction",
    default=None,
)


@dataclass(slots=True)
class _Txn:
    session: Any
    read_only: bool
    isolation: str | None
    # Set when a joined block inside raised. The outer transaction then aborts.
    failed: bool = False


# How often a commit is asked again when MongoDB cannot say whether it happened.
COMMIT_TRIES = 3


def _has_label(error: BaseException, label: str) -> bool:
    has = getattr(error, "has_error_label", None)
    return bool(has and has(label))


def _conflict_of(error: BaseException) -> Exception | None:
    """The Conflict for a driver write conflict, or None for any other error."""
    if not isinstance(error, Exception) or isinstance(error, VectorError):
        return None
    if (
        _has_label(error, "TransientTransactionError")
        or getattr(error, "code", None) == _WRITE_CONFLICT
    ):
        return Conflict(
            "another request changed the same data at the same time, try again"
        )
    return None


def _numeric_forms(value: Any) -> list[Any]:
    """What a decimal filter matches: the Decimal128 of new rows, and the text
    that 0.2.0 wrote (`12.50`, `-3`), as a pattern. Range filters match Decimal128 only."""
    stored = codec.to_sql("numeric", value, "mongo")
    text = codec._canonical(value)
    negative = "-" if text.startswith("-") else ""
    whole, dot, fraction = text.lstrip("-").partition(".")
    if dot:
        body = re.escape(whole) + r"\." + re.escape(fraction) + "0*"
    else:
        body = re.escape(whole) + r"(\.0*)?"
    return [stored, re.compile("^" + re.escape(negative) + body + "$")]


def condition(node: Condition) -> dict[str, Any]:
    """The filter of one condition. Pure: no server needed."""
    if isinstance(node, Compare):
        field = node.column.name
        about = node.column.model.__vector_model__.columns[field]
        if about.is_json:
            raise TypeError(
                f"{node.column!r} is stored as JSON, so it cannot be compared. Use db.sql"
            )
        if isinstance(node.value, dict | list | tuple | set):
            raise Invalid(
                f"{field}: a filter takes one value, not a document or a list"
            )
        if node.value is None:
            return {field: {"$eq" if node.sign == "=" else "$ne": None}}
        if about.sql_type == "numeric" and node.sign in ("=", "<>"):
            same = {field: {"$in": _numeric_forms(node.value)}}
            return same if node.sign == "=" else {"$nor": [same]}
        return {
            field: {
                _COMPARE[node.sign]: codec.to_sql(about.sql_type, node.value, "mongo")
            }
        }
    if isinstance(node, In):
        about = node.column.model.__vector_model__.columns[node.column.name]
        if about.sql_type == "numeric":
            values = [form for value in node.values for form in _numeric_forms(value)]
        else:
            values = [
                codec.to_sql(about.sql_type, value, "mongo") for value in node.values
            ]
        return {node.column.name: {"$in": values}}
    if isinstance(node, Like):
        start = "" if node.before else "^"
        end = "" if node.after else "$"
        found = {"$regex": f"{start}{re.escape(node.text)}{end}"}
        if node.fold:
            # PCRE with UTF-8: letters fold as the regex engine folds them.
            found["$options"] = "i"
        return {node.column.name: found}
    if isinstance(node, Search):
        _one_searchable(node.column.model.__vector_model__)
        if not node.words:
            return {node.column.name: {"$in": []}}
        # Each word in quotes must be there; without quotes one of them would do.
        text = {"$text": {"$search": " ".join(f'"{word}"' for word in node.words), "$language": "none"}}
        # A phrase also matches inside a longer word, such as "car" in "scared", so the whole word is asked for.
        whole = [
            {node.column.name: {"$regex": rf"(?<![\p{{L}}\p{{N}}]){re.escape(word)}(?![\p{{L}}\p{{N}}])", "$options": "i"}}
            for word in node.words
        ]
        return {"$and": [text, *whole]}
    if isinstance(node, Both):
        if node.word.upper() != "AND" and any(searches(node)):
            raise DatabaseError("MongoDB cannot search inside |. Put .search(...) next to the other conditions")
        word = "$and" if node.word.upper() == "AND" else "$or"
        return {word: [condition(node.left), condition(node.right)]}
    if isinstance(node, Not):
        if any(searches(node)):
            raise DatabaseError("MongoDB cannot search inside ~. Put .search(...) next to the other conditions")
        return {"$nor": [condition(node.inner)]}
    raise TypeError(f"{type(node).__name__} is not a condition MongoDB supports")


def _one_searchable(meta: Meta) -> None:
    if sum(column.searchable for column in meta.columns.values()) > 1:
        raise StartupError(f"{meta.cls.__name__}: MongoDB has one text index per collection, so one Searchable()")


def _words_name(column: str) -> str:
    """The hidden field with the words of a Searchable() field."""
    return f"vector2_words_{column}"


def _worded(meta: Meta, values: dict[str, Any]) -> dict[str, Any]:
    """The values to store. The text index splits its own way, so it gets the words that a search compares."""
    words = {
        _words_name(name): None if values[name] is None else " ".join(words_of(values[name]))
        for name, column in meta.columns.items() if column.searchable and name in values
    }
    return {**values, **words} if words else values


def hidden(meta: Meta) -> list[dict[str, Any]]:
    """The filter that hides soft-deleted rows. `{field: null}` also matches a
    missing field, so a document without the field counts as not deleted."""
    if meta.soft_name and hides_deleted():
        return [{meta.soft_name: {"$eq": None}}]
    return []


def build_filter(
    meta: Meta, scope: str | None, conditions: tuple[Condition, ...] = ()
) -> dict[str, Any]:
    """The whole filter of a query: the tenant, the soft-delete mark, then the conditions. Checked before it is returned."""
    clauses: list[dict[str, Any]] = []
    if scope is not None:
        clauses.append({meta.tenant_name: {"$eq": scope}})
    clauses += hidden(meta)
    clauses += [condition(node) for node in conditions]
    query = {"$and": clauses} if clauses else {}
    validate(query, set(meta.columns))
    return query


def validate(node: Any, fields: set[str], *, top: bool = True) -> None:
    """Refuses any operator that the adapter did not build, and any unknown field."""
    if not isinstance(node, dict):
        raise DatabaseError("MongoDB filter refused: a filter must be a document")
    for key, value in node.items():
        if key in _LOGIC:
            if not isinstance(value, list):
                raise DatabaseError(f"MongoDB filter refused: {key} takes a list")
            for item in value:
                validate(item, fields, top=False)
        elif key == "$text":
            if set(value) != {"$search", "$language"} or not all(isinstance(part, str) for part in value.values()):
                raise DatabaseError("MongoDB filter refused: $text takes words")
        elif key.startswith("$"):
            raise DatabaseError(
                f"MongoDB filter refused: the operator {key} is not allowed"
            )
        elif key not in fields:
            raise Invalid(f"{key}: there is no such field")
        elif isinstance(value, dict):
            if not value:
                raise DatabaseError(
                    f"MongoDB filter refused: {key} has an empty operator document"
                )
            for operator, operand in value.items():
                # `icontains` and `istarts_with`: a search without case, no other flag.
                if operator == "$options" and operand == "i" and "$regex" in value:
                    continue
                if operator not in _FIELD_OPERATORS:
                    raise DatabaseError(
                        f"MongoDB filter refused: the operator {operator} is not allowed"
                    )
                if operator == "$in" and not isinstance(operand, list):
                    raise DatabaseError("MongoDB filter refused: $in takes a list")
                if isinstance(operand, dict):
                    raise DatabaseError(
                        f"MongoDB filter refused: {key} takes a plain value"
                    )
        elif isinstance(value, list | tuple | set):
            raise DatabaseError(f"MongoDB filter refused: {key} takes one value")


def projection_of(select: Select[Any]) -> dict[str, Any]:
    return {"_id": 0, _RANK: {"$meta": "textScore"}} if select.ranked() else {"_id": 0}


def sort_for(select: Select[Any]) -> list[tuple[str, Any]]:
    ranks = [(_RANK, {"$meta": "textScore"})] if select.ranked() else []
    return ranks + [(sort.column.name, -1 if sort.down else 1) for sort in select.all_sorts()]


_RANK = "vector2_rank"


@filtered
class MongoPort(Db):
    """`Db`'s methods for MongoDB. Raw SQL and the cache are refused."""

    def __init__(self, client: Any, database: Any):
        # Db.__init__ builds the native PostgreSQL engine. This adapter has none.
        self._client = client
        self._database = database
        self.kind = "mongodb"
        self._admin_sql = False
        self._cache = None
        self._replicas = None
        self._readers: dict = {}
        self._txn_ready = False
        # Seconds a commit may keep retrying. open_mongo sets it from the settings.
        self.wait = 10.0

    def _collection(self, meta: Meta) -> Any:
        return self._database[meta.table]

    def _session(self) -> Any:
        """The session of the transaction of this task on this port, or None."""
        found = _active.get()
        return found[1].session if found is not None and found[0] is self else None

    def _writable(self) -> None:
        found = _active.get()
        if found is not None and found[0] is self and found[1].read_only:
            raise DatabaseError("this transaction is read only")

    async def _run(
        self, sql: str, values: list[Any], reader=None, **options: Any
    ) -> tuple[list, int]:
        raise DatabaseError(
            "MongoDB has no SQL. This feature needs a PostgreSQL database"
        )

    def diagnostics(self) -> dict[str, Any]:
        return {"kind": self.kind}

    async def ping(self) -> None:
        from pymongo.errors import PyMongoError

        try:
            await self._database.command("ping")
        except PyMongoError:
            raise Unavailable("the database cannot be reached, try again") from None

    async def close(self) -> None:
        await self._client.close()

    # Transactions

    def transaction(self, isolation: Any = None, *, read_only: bool = False):
        """Everything inside happens together, or not at all. A transaction inside
        another one joins it: a failure inside still undoes the outer one.
        MongoDB gives snapshot isolation, so "repeatable read" and "read committed"
        are honoured, and "serializable" is refused."""
        if isolation is not None and isolation not in ISOLATIONS:
            raise TypeError(f"isolation must be one of {', '.join(ISOLATIONS)}")
        if isolation == "serializable":
            raise DatabaseError(
                "MongoDB gives snapshot isolation, which is repeatable read. serializable cannot be "
                "honoured, so it is refused. Use isolation='repeatable read'"
            )
        return self._transaction(isolation, read_only)

    async def _replica_set(self) -> None:
        if self._txn_ready:
            return
        from pymongo.errors import PyMongoError

        try:
            hello = await self._database.command("hello")
        except PyMongoError:
            raise Unavailable("the database cannot be reached, try again") from None
        if "setName" not in hello and hello.get("msg") != "isdbgrid":
            raise DatabaseError(
                "MongoDB transactions need a replica set. This server is standalone: start it as a "
                "replica set, even with one member, to use db.transaction() and add_all()"
            )
        self._txn_ready = True

    @contextlib.asynccontextmanager
    async def _transaction(
        self, isolation: str | None, read_only: bool
    ) -> AsyncIterator[None]:
        found = _active.get()
        if found is not None and found[0] is self:
            outer = found[1]
            if (
                isolation is not None and isolation != outer.isolation
            ) or read_only != outer.read_only:
                raise DatabaseError(
                    "a transaction inside another one cannot ask for a different isolation or read_only: "
                    "the outer transaction decides. Remove the argument, or make it match the outer one"
                )
            try:
                yield
            except BaseException:
                # The caller may catch this and go on. The outer commit must not keep the half-done part.
                outer.failed = True
                raise
            return
        await self._replica_set()
        from pymongo.read_concern import ReadConcern

        concern = {
            None: None,
            "read committed": ReadConcern("majority"),
            "repeatable read": ReadConcern("snapshot"),
        }[isolation]
        # The real driver starts a session without waiting; the transaction calls do wait.
        session = self._client.start_session()
        txn = _Txn(session, read_only, isolation)
        token = _active.set((self, txn))
        try:
            if concern is None:
                await session.start_transaction()
            else:
                await session.start_transaction(read_concern=concern)
            try:
                yield
                if txn.failed:
                    raise DatabaseError(
                        "a nested block of this transaction failed, so the whole transaction "
                        "is aborted and nothing is saved"
                    )
            except BaseException as error:
                await self._abort(session)
                converted = _conflict_of(error)
                if converted is None:
                    raise
                raise converted from error
            await self._commit(session)
        finally:
            _active.reset(token)
            with contextlib.suppress(Exception):
                await session.end_session()

    async def _abort(self, session: Any) -> None:
        if session.in_transaction:
            with contextlib.suppress(Exception):
                await session.abort_transaction()

    async def _commit(self, session: Any) -> None:
        """Commits. When MongoDB cannot say whether the commit happened, the commit is
        asked again (a commit may be repeated) until COMMIT_TRIES or the time limit. Then
        the result is reported as unknown, and the transaction is not aborted, since it
        may have committed."""
        from pymongo.errors import PyMongoError

        deadline = time.monotonic() + self.wait
        attempt = 0
        while True:
            attempt += 1
            try:
                await session.commit_transaction()
                return
            except PyMongoError as error:
                if _has_label(error, "UnknownTransactionCommitResult"):
                    if attempt < COMMIT_TRIES and time.monotonic() < deadline:
                        await asyncio.sleep(0.1 * attempt)
                        continue
                    raise Unavailable(
                        "MongoDB did not confirm the commit, so the result is unknown. "
                        "Check the data before you retry the work"
                    ) from error
                await self._abort(session)
                converted = _conflict_of(error)
                if converted is None:
                    raise
                raise converted from error

    # Refused features

    async def sql(
        self, statement: Any, into: type | None = None, *, allow_all: bool = False
    ) -> list:
        raise DatabaseError(
            "MongoDB has no SQL. Use get, find, add, save, remove, count or exists"
        )

    async def set_many(self, model: type, column: Any, values: dict, *, keep_version: bool = False) -> list:
        raise DatabaseError("MongoDB has no set_many. Use update or change for each row")

    async def admin_sql(
        self, statement: Any, into: type | None = None, *, allow_all: bool = False
    ) -> list:
        raise DatabaseError("MongoDB has no SQL. Admin SQL is for PostgreSQL")

    # Reading

    def _model(self, meta: Meta, document: dict[str, Any]) -> Any:
        return self._opened(meta, meta.cls(
            **{
                name: codec.from_column(
                    meta.cls, name, column.sql_type, document.get(name)
                )
                for name, column in meta.columns.items()
            }
        ))

    async def _load_view(self, view: View, key: object) -> Any:
        from vector2.data.port.load import answer
        from vector2.data.port.load_mongo import pipeline, result

        cursor = await self._collection(view.root).aggregate(pipeline(view, key), session=self._session())
        rows = await cursor.to_list(1)
        return answer(view, result(view, rows[0] if rows else None))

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
        if lock:
            raise DatabaseError(
                "MongoDB has no row locks. Use a version field and save()"
            )
        meta = meta_of(model)
        query = build_filter(meta, tenant.scope(meta))
        key_filter = {
            meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}
        }
        query = {"$and": [query, key_filter]} if query else key_filter
        validate(query, set(meta.columns))
        document = await self._collection(meta).find_one(
            query, {"_id": 0}, session=self._session()
        )
        return self._model(meta, document) if document else None

    def _select(self, select: Select[Any] | type[Model]) -> Select[Any]:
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
                "MongoDB has no row locks. Use a version field and save()"
            )
        return select

    async def all[M: Model](
        self, select: Select[M] | type[M], *, cache: str | float | None = None
    ) -> list[M]:
        if cache is not None:
            raise DatabaseError("MongoDB has no worker cache. Remove cache=")
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        limit = select.most or UNLIMITED + 1
        cursor = self._collection(meta).find(
            query,
            projection_of(select),
            sort=sort_for(select),
            limit=limit,
            session=self._session(),
        )
        documents = await cursor.to_list(limit)
        if select.most is None and len(documents) > UNLIMITED:
            raise DatabaseError(
                f"a query for {select.model.__name__} found more than {UNLIMITED} rows. Add .limit(...)"
            )
        return [self._model(meta, document) for document in documents]

    async def first[M: Model](self, select: Select[M] | type[M]) -> M | None:
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        document = await self._collection(meta).find_one(
            query,
            projection_of(select),
            sort=sort_for(select),
            session=self._session(),
        )
        return self._model(meta, document) if document else None

    async def count(self, select: Select[Any] | type[Model]) -> int:
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        return await self._collection(meta).count_documents(
            query, session=self._session()
        )

    async def counts(self, select: Select[Any] | type[Model], *conditions: Condition | bool) -> list[int]:
        select, parts = counted(self._select(select), conditions)
        return [await self.count(select), *[await self.count(select.where(part)) for part in parts]]

    async def counts_of(self, ref: Column, key: object, *conditions: Condition | bool) -> list[int]:
        return await counts_apart(self, ref, key, conditions)

    async def _grouped(self, select: Select[Any], grouping: Grouping) -> list[dict[str, Any]]:
        select = self._select(select)
        meta = meta_of(select.model)

        def value(name: str) -> Any:
            # Old rows hold a decimal as text, which $sum would skip and $min would sort apart.
            return {"$toDecimal": f"${name}"} if meta.columns[name].sql_type == "numeric" else f"${name}"

        parts: dict[str, Any] = {}
        for i, (function, column) in enumerate(grouping.parts):
            if column is None:
                parts[f"a{i}"] = {"$sum": 1}
            elif function == "count":
                parts[f"a{i}"] = {"$sum": {"$cond": [{"$ne": [{"$ifNull": [f"${column}", None]}, None]}, 1, 0]}}
            else:
                parts[f"a{i}"] = {f"${function}": value(column)}
        by = {f"g{i}": {"$ifNull": [value(name), None]} for i, name in enumerate(grouping.by)}
        stages: list[dict[str, Any]] = [
            {"$match": build_filter(meta, tenant.scope(meta), select.conditions)},
            {"$group": {"_id": by or None, **parts}},
        ]
        if grouping.by:
            sort = {f"_id.g{grouping.by.index(name)}": -1 if down else 1 for name, down in order_of(select, grouping)}
            stages.append({"$sort": sort})
        stages.append({"$limit": grouping.rows})
        cursor = await self._collection(meta).aggregate(stages, session=self._session())
        rows = [{**(row.pop("_id") or {}), **row} for row in await cursor.to_list(grouping.rows)]
        if rows or grouping.by:
            return rows
        # SQL gives one row for no rows at all; MongoDB gives none.
        return [{f"a{i}": 0 if function == "count" else None for i, (function, _) in enumerate(grouping.parts)}]

    async def _add_rows(self, rows: list[Any]) -> list[Any]:
        return [await self.add(row) for row in rows]

    # Writing

    async def _next_key(self, meta: Meta) -> int:
        # The counter is outside any transaction: a rolled-back row leaves a gap.
        from pymongo import ReturnDocument

        counter = await self._database[_COUNTERS].find_one_and_update(
            {"_id": meta.table},
            {"$inc": {"seq": 1}},
            upsert=True,
            return_document=ReturnDocument.AFTER,
        )
        return int(counter["seq"])

    async def _check_references(
        self, meta: Meta, values: dict[str, Any], row_tenant: str | None
    ) -> None:
        """A Ref must point at a row that exists and is not soft-deleted. For a
        tenant model the row must be in the same tenant. Missing: NotFound for a
        tenant target (as PostgreSQL), Invalid for a global one (as its foreign key)."""
        session = self._session()
        for name, value in values.items():
            column = meta.columns[name]
            if column.ref is None or value is None:
                continue
            target = meta.target(column)
            if target.tenant_name and row_tenant is None:
                raise NotFound(f"there is no such {target.cls.__name__}")
            clauses: list[dict[str, Any]] = [
                {
                    target.key.name: {
                        "$eq": codec.to_sql(target.key.sql_type, value, "mongo")
                    }
                },
            ]
            if target.tenant_name:
                clauses.append({target.tenant_name: {"$eq": row_tenant}})
            found = await self._collection(target).find_one(
                {"$and": clauses}, {"_id": 1}, session=session
            )
            if found is None:
                if target.tenant_name:
                    raise NotFound(f"there is no such {target.cls.__name__}")
                raise Invalid("a referenced row does not exist")

    async def _document(self, meta: Meta, row: Any) -> dict[str, Any]:
        """A new row as it is stored, checked."""
        scope = tenant.scope(meta)
        document: dict[str, Any] = {}
        checked: dict[str, Any] = {}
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
                    value = uuid_v7()
                elif column.made == "now":
                    from datetime import UTC, datetime

                    value = datetime.now(UTC)
                elif column.made == "version":
                    value = 1
            if value is None and not column.nullable:
                raise Invalid(f"{column.name}: is required")
            checked[column.name] = value
            document[column.name] = codec.to_sql(column.sql_type, value, "mongo")
        rules.check_values(meta, checked)
        row_tenant = document.get(meta.tenant_name) if meta.tenant_name else None
        given = {name: getattr(row, name) for name in document}
        await self._check_references(meta, given, row_tenant)
        return _worded(meta, self._sealed(meta, document, row_tenant, document.get(meta.key.name)))

    async def add[M: Model](self, row: M) -> M:
        meta = meta_of(type(row))
        self._writable()
        document = await self._document(meta, row)
        try:
            await self._collection(meta).insert_one(document, session=self._session())
        except Exception as error:
            if type(error).__name__ == "DuplicateKeyError":
                raise Conflict(f"this {meta.cls.__name__} exists already") from None
            raise
        return self._model(meta, document)

    def _in_transaction(self) -> bool:
        return self._session() is not None

    async def _save_by(self, meta: Meta, row: Any, fields: tuple[str, ...], changes: dict[str, Any]) -> Any:
        from pymongo import ReturnDocument

        version = meta.version_name
        if meta.encrypted or version and getattr(row, version) is not None:
            # The version must be compared with the stored one, so the row is read first.
            return await self._save_in_steps(meta, row, fields, changes, add_first=False)
        self._writable()
        document = await self._document(meta, row)
        # A key that holds across tenants still finds only the caller's row.
        owned = (meta.tenant_name,) if tenant.scope(meta) is not None else ()
        same = {name: document[name] for name in (*fields, *owned)}
        written = [*changes, *(_words_name(name) for name in changes)]
        sets = {name: document[name] for name in written if name in document}
        clauses = [{name: {"$eq": value}} for name, value in same.items()] + hidden(meta)
        fixed = {*same, *sets, version, meta.soft_name if hidden(meta) else None}
        update: dict[str, Any] = {"$setOnInsert": {k: v for k, v in document.items() if k not in fixed}}
        if sets:
            update["$set"] = sets
        if version:
            update["$inc"] = {version: 1}
        for attempt in range(2):
            try:
                stored = await self._collection(meta).find_one_and_update(
                    {"$and": clauses}, update, upsert=True, projection={"_id": 0},
                    return_document=ReturnDocument.AFTER, session=self._session(),
                )
                return self._model(meta, stored)
            except Exception as error:
                if type(error).__name__ != "DuplicateKeyError":
                    raise
                # Two inserted at once: the second try finds the winner. Not in a transaction,
                # which the error has ended.
                if attempt or self._in_transaction():
                    break
        raise Conflict(f"this {meta.cls.__name__} could not be saved: it was changed or deleted meanwhile")

    async def update[M: Model](self, row: M, **changes: Any) -> M:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        self._writable()
        if not changes:
            raise TypeError("say what to change: db.update(order, quantity=5)")
        for name in changes:
            if name not in meta.columns or name in (
                meta.key.name,
                meta.version_name,
                meta.tenant_name,
            ):
                raise TypeError(
                    f"{meta.cls.__name__}.{name} cannot be changed this way"
                )
        rules.check_values(meta, changes)
        key = getattr(row, meta.key.name)
        row_tenant = (
            scope
            if scope is not None
            else (getattr(row, meta.tenant_name) if meta.tenant_name else None)
        )
        await self._check_references(meta, changes, row_tenant)
        clauses: list[dict[str, Any]] = [
            {meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}
        ]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        clauses += hidden(meta)
        update: dict[str, Any] = {
            "$set": _worded(meta, {
                name: codec.to_sql(meta.columns[name].sql_type, value, "mongo")
                for name, value in self._sealed(meta, changes, row_tenant, key).items()
            })
        }
        if version := meta.version_name:
            clauses.append({version: {"$eq": getattr(row, version)}})
            update["$inc"] = {version: 1}
        # One step: a row deleted right after the write must not read back as None.
        document = await self._collection(meta).find_one_and_update(
            {"$and": clauses}, update, {"_id": 0}, return_document=True,
            session=self._session(),
        )
        if document is None:
            raise await self._missing(meta, key, scope)
        return self._model(meta, document)

    async def change[M: Model](self, model: type[M], key: object, *changes: Any) -> M:
        meta = meta_of(model)
        scope = tenant.scope(meta)
        self._writable()
        if not changes:
            raise TypeError(
                "say what to change: db.change(Stock, id, Stock.quantity.decrement(1))"
            )
        clauses = [
            {meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}
        ]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        clauses += hidden(meta)
        increments: dict[str, Any] = {}

        def wire(name: str, value: Any) -> Any:
            # A decimal goes to the server as Decimal128: exact, and compared as a number.
            column = meta.columns[name]
            return (
                codec.to_sql(column.sql_type, value, "mongo")
                if column.sql_type == "numeric"
                else value
            )

        for change in changes:
            name = change.column.name
            by = change.by if change.up else -change.by
            increments[name] = wire(name, by)
            for op, number in rules.change_window(
                meta.columns[name], change.up, change.by
            ):
                # The value after the change must obey the field rules, in this same filter.
                clauses.append(
                    {name: {"$gte" if op == ">=" else "$lte": wire(name, number)}}
                )
            if change.bound is not None:
                # After the change the value must stay within the bound.
                if change.up:
                    clauses.append(
                        {
                            name: {
                                "$lte": wire(
                                    name,
                                    codec.exact_move(change.bound, change.by, False),
                                )
                            }
                        }
                    )
                else:
                    clauses.append(
                        {
                            name: {
                                "$gte": wire(
                                    name,
                                    codec.exact_move(change.bound, change.by, True),
                                )
                            }
                        }
                    )
        update: dict[str, Any] = {"$inc": increments}
        if version := meta.version_name:
            update["$inc"][version] = 1
        document = await self._collection(meta).find_one_and_update(
            {"$and": clauses}, update, {"_id": 0}, return_document=True,
            session=self._session(),
        )
        if document is not None:
            return self._model(meta, document)
        row = await self.find(model, key)
        if row is None:
            raise NotFound(f"there is no such {model.__name__}")
        rules.explain_change(meta, row, changes)
        raise Conflict("not enough left for this change")

    async def delete(self, row: Model) -> None:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        self._writable()
        key = getattr(row, meta.key.name)
        clauses = [
            {meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}
        ]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        clauses += hidden(meta)
        version = meta.version_name
        if version:
            clauses.append({version: {"$eq": getattr(row, version)}})
        if marks_only(meta):
            # A soft delete marks the row. Rows that reference it are not touched, as in PostgreSQL.
            stamp = codec.to_sql("timestamptz", _now(), "mongo")
            update: dict[str, Any] = {"$set": {meta.soft_name: stamp}}
            if version:
                update["$inc"] = {version: 1}
            result = await self._collection(meta).update_one(
                {"$and": clauses}, update, session=self._session()
            )
            if result.matched_count == 0:
                raise await self._missing(meta, key, scope)
            return
        rule = await _references(meta)
        if any(column.ref.on_delete != "restrict" for _, column in rule):
            # Cascades and null-outs must land together with the delete, so they need a transaction.
            async with self.transaction():
                await self._delete_hard(meta, row, key, clauses, scope)
            return
        await self._delete_hard(meta, row, key, clauses, scope)

    async def _delete_hard(
        self,
        meta: Meta,
        row: Model,
        key: object,
        clauses: list[dict[str, Any]],
        scope: str | None,
    ) -> None:
        session = self._session()
        found = await self._collection(meta).find_one(
            {"$and": clauses}, {"_id": 1}, session=session
        )
        if found is None:
            raise await self._missing(meta, key, scope)
        await self._release(meta, key, scope, session)
        result = await self._collection(meta).delete_one(
            {"$and": clauses}, session=session
        )
        if result.deleted_count == 0:
            raise await self._missing(meta, key, scope)

    async def _release(
        self, meta: Meta, key: object, tenant_value: str | None, session: Any
    ) -> None:
        """Applies the on_delete of every Ref that points at this row, before it goes."""
        for other, column in await _references(meta):
            filter_: dict[str, Any] = {
                column.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}
            }
            if other.tenant_name and tenant_value is not None:
                filter_ = {
                    "$and": [filter_, {other.tenant_name: {"$eq": tenant_value}}]
                }
            collection = self._collection(other)
            policy = column.ref.on_delete
            if policy == "restrict":
                if (
                    await collection.find_one(filter_, {"_id": 1}, session=session)
                    is not None
                ):
                    raise Conflict(f"this {meta.cls.__name__} is still in use")
            elif policy == "set_null":
                await collection.update_many(
                    filter_, {"$set": {column.name: None}}, session=session
                )
            else:
                children = await collection.find(
                    filter_, {other.key.name: 1, "_id": 0}, session=session
                ).to_list(None)
                for child in children:
                    child_key = child[other.key.name]
                    await self._release(other, child_key, tenant_value, session)
                    await collection.delete_one(
                        {other.key.name: child_key}, session=session
                    )

    async def _missing(self, meta: Meta, key: object, scope: str | None) -> Exception:
        if meta.version_name:
            clauses = [
                {meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}
            ]
            if scope is not None:
                clauses.append({meta.tenant_name: {"$eq": scope}})
            clauses += hidden(meta)
            if await self._collection(meta).find_one(
                {"$and": clauses}, {"_id": 1}, session=self._session()
            ):
                return Conflict(
                    f"this {meta.cls.__name__} was changed by somebody else since it was read. Read it again"
                )
        return NotFound(f"there is no such {meta.cls.__name__}")

    async def create_tables(self, *models: type[Model]) -> None:
        """Creates the indexes of these models. Collections appear with their first document."""
        for model in models:
            meta = meta_of(model)
            collection = self._collection(meta)
            await collection.create_index([(meta.key.name, 1)], unique=True)
            for fields in meta.unique_keys:
                await collection.create_index(
                    [(name, 1) for name in fields], unique=True
                )
            for column in meta.columns.values():
                if column.index and (column.name,) not in meta.unique_keys:
                    await collection.create_index([(column.name, 1)])
            _one_searchable(meta)
            for column in meta.columns.values():
                if column.searchable:
                    # No stemming or stop words. A field called "language" means nothing to it.
                    await collection.create_index(
                        [(_words_name(column.name), "text")], default_language="none", language_override="vector2_language"
                    )
            for group in meta.index:
                await collection.create_index([(name, 1) for name in group])


async def _references(meta: Meta) -> list[tuple[Meta, ColumnMeta]]:
    """The (model, column) pairs of every Ref that points at this model's table."""
    found: list[tuple[Meta, ColumnMeta]] = []
    for model in _every_model():
        other = meta_of(model)
        for column in other.columns.values():
            if column.ref is not None and other.target(column).table == meta.table:
                found.append((other, column))
    return found


def _now() -> Any:
    from datetime import UTC, datetime

    return datetime.now(UTC)


def uuid_v7() -> str:
    import uuid

    return str(uuid.uuid7())


@contextlib.asynccontextmanager
async def open_mongo(
    settings: DatabaseSettings, folder: Path = Path()
) -> AsyncIterator[MongoPort]:
    """Connects and closes at the end. The driver is imported only here."""
    try:
        from pymongo import AsyncMongoClient
    except ImportError:
        raise StartupError(
            'MongoDB needs its driver. Install the extra: pip install "vector2api[mongodb]"'
        ) from None
    options: dict[str, Any] = {
        "host": settings.host,
        "port": settings.port,
        "username": settings.user,
        "password": settings.password.reveal() if settings.password else None,
        "tls": settings.tls != "off",
        "serverSelectionTimeoutMS": int(settings.wait * 1000),
    }
    if settings.ca:
        options["tlsCAFile"] = str(folder / settings.ca)
    if active():
        from pymongo.monitoring import CommandListener

        class Queries(CommandListener):
            def started(self, event):
                observe_mongo(event.command_name, event.command)

            def succeeded(self, event):
                pass

            def failed(self, event):
                pass

        options["event_listeners"] = [Queries()]
    client = AsyncMongoClient(**options)
    port = MongoPort(client, client[settings.name])
    port.wait = settings.wait
    try:
        await port.ping()
    except Unavailable:
        await client.close()
        raise StartupError(
            "MongoDB cannot be reached. Check host, port, user, password and TLS"
        ) from None
    try:
        yield port
    finally:
        await port.close()
