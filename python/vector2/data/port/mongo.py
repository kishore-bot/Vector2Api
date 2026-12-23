"""MongoDB: `Repo[T]`'s methods over documents. Install with the `mongodb` extra.

Each model is a collection, each field a document field. Every query carries
the tenant filter, and the filter is built here from the condition objects of
the models. Values are always wrapped in an operator, so a value that looks like
an operator is only a value. Refused: `$where`, JavaScript, `$expr`, and any
operator outside the short list below. SQL-only features raise a clear error.
"""

import contextlib
import re
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

from vector2.config.settings import DatabaseSettings
from vector2.core.errors import Conflict, DatabaseError, Invalid, NotFound, StartupError, Unavailable
from vector2.data import tenant
from vector2.data.port import codec
from vector2.data.db import UNLIMITED, Db
from vector2.data.model import Meta, Model, meta_of
from vector2.data.select import Both, Compare, Condition, In, Like, Not, Select

# The only operators a filter may use. Logic operators go at the top or around them.
_COMPARE = {"=": "$eq", "<>": "$ne", "<": "$lt", "<=": "$lte", ">": "$gt", ">=": "$gte"}
_FIELD_OPERATORS = frozenset({"$eq", "$ne", "$lt", "$lte", "$gt", "$gte", "$in", "$regex"})
_LOGIC = frozenset({"$and", "$or", "$nor"})
_COUNTERS = "vector2_counters"


def condition(node: Condition) -> dict[str, Any]:
    """The filter of one condition. Pure: no server needed."""
    if isinstance(node, Compare):
        field = node.column.name
        about = node.column.model.__vector_model__.columns[field]
        if about.is_json:
            raise TypeError(f"{node.column!r} is stored as JSON, so it cannot be compared. Use db.sql")
        if isinstance(node.value, dict | list | tuple | set):
            raise Invalid(f"{field}: a filter takes one value, not a document or a list")
        if node.value is None:
            return {field: {"$eq" if node.sign == "=" else "$ne": None}}
        return {field: {_COMPARE[node.sign]: codec.to_sql(about.sql_type, node.value, "mongo")}}
    if isinstance(node, In):
        about = node.column.model.__vector_model__.columns[node.column.name]
        values = [codec.to_sql(about.sql_type, value, "mongo") for value in node.values]
        return {node.column.name: {"$in": values}}
    if isinstance(node, Like):
        start = "" if node.before else "^"
        end = "" if node.after else "$"
        return {node.column.name: {"$regex": f"{start}{re.escape(node.text)}{end}"}}
    if isinstance(node, Both):
        word = "$and" if node.word.upper() == "AND" else "$or"
        return {word: [condition(node.left), condition(node.right)]}
    if isinstance(node, Not):
        return {"$nor": [condition(node.inner)]}
    raise TypeError(f"{type(node).__name__} is not a condition MongoDB supports")


def build_filter(meta: Meta, scope: str | None, conditions: tuple[Condition, ...] = ()) -> dict[str, Any]:
    """The whole filter of a query: the tenant first, then the conditions. Checked before it is returned."""
    clauses: list[dict[str, Any]] = []
    if scope is not None:
        clauses.append({meta.tenant_name: {"$eq": scope}})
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
        elif key.startswith("$"):
            raise DatabaseError(f"MongoDB filter refused: the operator {key} is not allowed")
        elif key not in fields:
            raise Invalid(f"{key}: there is no such field")
        elif isinstance(value, dict):
            if not value:
                raise DatabaseError(f"MongoDB filter refused: {key} has an empty operator document")
            for operator, operand in value.items():
                if operator not in _FIELD_OPERATORS:
                    raise DatabaseError(f"MongoDB filter refused: the operator {operator} is not allowed")
                if operator == "$in" and not isinstance(operand, list):
                    raise DatabaseError("MongoDB filter refused: $in takes a list")
                if isinstance(operand, dict):
                    raise DatabaseError(f"MongoDB filter refused: {key} takes a plain value")
        elif isinstance(value, list | tuple | set):
            raise DatabaseError(f"MongoDB filter refused: {key} takes one value")


def sort_for(select: Select[Any]) -> list[tuple[str, int]]:
    return [(sort.column.name, -1 if sort.down else 1) for sort in select.all_sorts()]


class MongoPort(Db):
    """`Db`'s methods for MongoDB. A transaction, raw SQL and the cache are refused."""

    def __init__(self, client: Any, database: Any):
        # Db.__init__ builds the native PostgreSQL engine. This adapter has none.
        self._client = client
        self._database = database
        self.kind = "mongodb"
        self._admin_sql = False
        self._cache = None
        self._replicas = None
        self._readers: dict = {}

    def _collection(self, meta: Meta) -> Any:
        return self._database[meta.table]

    async def _run(self, sql: str, values: list[Any], reader=None, **options: Any) -> tuple[list, int]:
        raise DatabaseError("MongoDB has no SQL. This feature needs a PostgreSQL database")

    def diagnostics(self) -> dict[str, Any]:
        return {"kind": self.kind}

    async def ping(self) -> None:
        try:
            await self._database.command("ping")
        except Exception:
            raise Unavailable("the database cannot be reached, try again") from None

    async def close(self) -> None:
        await self._client.close()

    # Refused features

    def transaction(self, isolation: Any = None, *, read_only: bool = False):
        raise DatabaseError("MongoDB has no transactions in this release. Write one document at a time")

    async def sql(self, statement: Any, into: type | None = None, *, allow_all: bool = False) -> list:
        raise DatabaseError("MongoDB has no SQL. Use get, find, add, save, remove, count or exists")

    async def admin_sql(self, statement: Any, into: type | None = None, *, allow_all: bool = False) -> list:
        raise DatabaseError("MongoDB has no SQL. Admin SQL is for PostgreSQL")

    # Reading

    def _model(self, meta: Meta, document: dict[str, Any]) -> Any:
        return meta.cls(**{
            name: codec.from_sql(column.sql_type, document.get(name)) for name, column in meta.columns.items()
        })

    async def get[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M:
        found = await self.find(model, key, lock=lock, fresh=fresh)
        if found is None:
            raise NotFound(f"there is no such {model.__name__}")
        return found

    async def find[M: Model](self, model: type[M], key: object, *, lock: bool = False, fresh: bool = False) -> M | None:
        if lock:
            raise DatabaseError("MongoDB has no row locks. Use a version field and save()")
        meta = meta_of(model)
        query = build_filter(meta, tenant.scope(meta))
        key_filter = {meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}
        query = {"$and": [query, key_filter]} if query else key_filter
        validate(query, set(meta.columns))
        document = await self._collection(meta).find_one(query, {"_id": 0})
        return self._model(meta, document) if document else None

    def _select(self, select: Select[Any] | type[Model]) -> Select[Any]:
        if not isinstance(select, Select):
            return Select(meta_of(select).cls)
        if select.size is not None or select.filters or select.shown or select.action is not None:
            raise TypeError("a query with .page(), .filter() or .only() is a route. Leave them out to read in code")
        if select.locking:
            raise DatabaseError("MongoDB has no row locks. Use a version field and save()")
        return select

    async def all[M: Model](self, select: Select[M] | type[M], *, cache: str | float | None = None) -> list[M]:
        if cache is not None:
            raise DatabaseError("MongoDB has no worker cache. Remove cache=")
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        limit = select.most or UNLIMITED + 1
        documents = await self._collection(meta).find(query, {"_id": 0}, sort=sort_for(select), limit=limit).to_list(limit)
        if select.most is None and len(documents) > UNLIMITED:
            raise DatabaseError(f"a query for {select.model.__name__} found more than {UNLIMITED} rows. Add .limit(...)")
        return [self._model(meta, document) for document in documents]

    async def first[M: Model](self, select: Select[M] | type[M]) -> M | None:
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        document = await self._collection(meta).find_one(query, {"_id": 0}, sort=sort_for(select))
        return self._model(meta, document) if document else None

    async def count(self, select: Select[Any] | type[Model]) -> int:
        select = self._select(select)
        meta = meta_of(select.model)
        query = build_filter(meta, tenant.scope(meta), select.conditions)
        return await self._collection(meta).count_documents(query)

    # Writing

    async def _next_key(self, meta: Meta) -> int:
        from pymongo import ReturnDocument

        counter = await self._database[_COUNTERS].find_one_and_update(
            {"_id": meta.table}, {"$inc": {"seq": 1}}, upsert=True, return_document=ReturnDocument.AFTER,
        )
        return int(counter["seq"])

    async def add[M: Model](self, row: M) -> M:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        document: dict[str, Any] = {}
        for column in meta.columns.values():
            value = getattr(row, column.name)
            if column.name == meta.tenant_name and scope is not None:
                if value is not None:
                    raise Invalid(f"{column.name}: leave the tenant field empty to use the caller's tenant")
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
            document[column.name] = codec.to_sql(column.sql_type, value, "mongo")
        try:
            await self._collection(meta).insert_one(document)
        except Exception as error:
            if type(error).__name__ == "DuplicateKeyError":
                raise Conflict(f"this {meta.cls.__name__} exists already") from None
            raise
        return self._model(meta, document)

    async def update[M: Model](self, row: M, **changes: Any) -> M:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        if not changes:
            raise TypeError("say what to change: db.update(order, quantity=5)")
        for name in changes:
            if name not in meta.columns or name in (meta.key.name, meta.version_name, meta.tenant_name):
                raise TypeError(f"{meta.cls.__name__}.{name} cannot be changed this way")
        key = getattr(row, meta.key.name)
        clauses = [{meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        update: dict[str, Any] = {"$set": {
            name: codec.to_sql(meta.columns[name].sql_type, value, "mongo") for name, value in changes.items()
        }}
        if version := meta.version_name:
            clauses.append({version: {"$eq": getattr(row, version)}})
            update["$inc"] = {version: 1}
        result = await self._collection(meta).update_one({"$and": clauses}, update)
        if result.matched_count == 0:
            raise await self._missing(meta, key, scope)
        return await self.find(meta.cls, key)

    async def change[M: Model](self, model: type[M], key: object, *changes: Any) -> M:
        meta = meta_of(model)
        scope = tenant.scope(meta)
        if not changes:
            raise TypeError("say what to change: db.change(Stock, id, Stock.quantity.decrement(1))")
        clauses = [{meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        increments: dict[str, Any] = {}
        for change in changes:
            name = change.column.name
            by = change.by if change.up else -change.by
            increments[name] = by
            if change.bound is not None:
                # After the change the value must stay within the bound.
                if change.up:
                    clauses.append({name: {"$lte": change.bound - change.by}})
                else:
                    clauses.append({name: {"$gte": change.bound + change.by}})
        update: dict[str, Any] = {"$inc": increments}
        if version := meta.version_name:
            update["$inc"][version] = 1
        result = await self._collection(meta).update_one({"$and": clauses}, update)
        if result.matched_count:
            return await self.find(model, key)
        if await self.find(model, key) is None:
            raise NotFound(f"there is no such {model.__name__}")
        raise Conflict("not enough left for this change")

    async def delete(self, row: Model) -> None:
        meta = meta_of(type(row))
        scope = tenant.scope(meta)
        key = getattr(row, meta.key.name)
        clauses = [{meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}]
        if scope is not None:
            clauses.append({meta.tenant_name: {"$eq": scope}})
        if version := meta.version_name:
            clauses.append({version: {"$eq": getattr(row, version)}})
        result = await self._collection(meta).delete_one({"$and": clauses})
        if result.deleted_count == 0:
            raise await self._missing(meta, key, scope)

    async def _missing(self, meta: Meta, key: object, scope: str | None) -> Exception:
        if meta.version_name:
            clauses = [{meta.key.name: {"$eq": codec.to_sql(meta.key.sql_type, key, "mongo")}}]
            if scope is not None:
                clauses.append({meta.tenant_name: {"$eq": scope}})
            if await self._collection(meta).find_one({"$and": clauses}):
                return Conflict(f"this {meta.cls.__name__} was changed by somebody else since it was read. Read it again")
        return NotFound(f"there is no such {meta.cls.__name__}")

    async def create_tables(self, *models: type[Model]) -> None:
        """Creates the indexes of these models. Collections appear with their first document."""
        for model in models:
            meta = meta_of(model)
            collection = self._collection(meta)
            await collection.create_index([(meta.key.name, 1)], unique=True)
            for fields in meta.unique_keys:
                await collection.create_index([(name, 1) for name in fields], unique=True)
            for column in meta.columns.values():
                if column.index and (column.name,) not in meta.unique_keys:
                    await collection.create_index([(column.name, 1)])
            for group in meta.index:
                await collection.create_index([(name, 1) for name in group])


def uuid_v7() -> str:
    import uuid

    return str(uuid.uuid7())


@contextlib.asynccontextmanager
async def open_mongo(settings: DatabaseSettings, folder: Path = Path()) -> AsyncIterator[MongoPort]:
    """Connects and closes at the end. The driver is imported only here."""
    try:
        from pymongo import AsyncMongoClient
    except ImportError:
        raise StartupError('MongoDB needs its driver. Install the extra: pip install "vector2[mongodb]"') from None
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
    client = AsyncMongoClient(**options)
    port = MongoPort(client, client[settings.name])
    try:
        await port.ping()
    except Unavailable:
        await client.close()
        raise StartupError("MongoDB cannot be reached. Check host, port, user, password and TLS") from None
    try:
        yield port
    finally:
        await port.close()
