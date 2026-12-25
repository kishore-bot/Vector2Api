"""Routes for one row by its key, which the engine answers without Python:

    @unit
    class Orders:                                               # at /orders
        one = query(Order).get()                                # GET    /orders/{id}
        create = query(Order).create(Order.number, Order.customer)  # POST   /orders
        change = query(Order).update(Order.status)              # PATCH  /orders/{id}
        remove = query(Order).delete()                          # DELETE /orders/{id}

Like a page, every statement is written here, once, at startup. Rust only
binds the values of a request and runs it. The tenant of the caller and the
soft delete are part of every statement, as in a page. A write does what
`db.add`, `db.update` and `db.delete` do in a `@command`: one transaction,
run again after a deadlock, the tenant from the caller, the version check,
the check of tenant references with FOR SHARE, and the same errors.

What Rust cannot do is refused at startup, never left out: JSON fields,
defaults made by a function, checks in `__post_init__`, and a write in an app
with `@cached` methods, whose results it would not clear.
"""

import dataclasses
from dataclasses import dataclass
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.types import FieldShape, Shape
from vector2.data.model import Meta, meta_of, quoted
from vector2.data.page import _compares
from vector2.data.select import Column, Select, is_tenant

# Where the value of a `$n` comes from, read by Rust (`Source` in v2-db):
#   ("key",)          the key in the path
#   ("tenant",)       the tenant of the caller
#   ("fixed", value)  a value of the declaration
#   ("field", i)      body field i, or its default when it was left out
#   ("sent", i)       whether body field i was sent
#   ("query", i)      query parameter i
#   ("uuid",)         a new UUID, version 7
type Source = tuple[Any, ...]

WRITES = ("create", "update", "delete")
_METHODS = {"get": "GET", "create": "POST", "update": "PATCH", "delete": "DELETE"}


class _Key:
    """Stands for the key of the path in a condition."""

    def __repr__(self) -> str:
        return "<the key in the path>"


KEY = _Key()


@dataclass(frozen=True, slots=True)
class RowPlan:
    """Read by the Rust side, except `method`, `body` and `query`."""

    kind: str
    statement: str
    params: list[Source]
    # The fields of the answer. None for a delete, whose answer is null.
    shown: list[FieldShape]
    # The answer when no row fits.
    missing: str
    # The caller must have a tenant, else 403 as in `vector2.data.tenant.scope`.
    tenant: bool
    method: str
    key: FieldShape
    # Writes only.
    body: Shape | None = None
    query: tuple[FieldShape, ...] = ()
    # The value of each body field that the client leaves out (create).
    defaults: tuple[Any, ...] = ()
    # The body field with the version, which is no change itself (update).
    version_at: int | None = None
    # Whether the row is there, to tell a stale version (409) from 404.
    exists: str | None = None
    exists_params: tuple[Source, ...] = ()
    # (body field, statement with $1 the value and $2 the tenant, 404 message).
    refs: tuple[tuple[int, str, str], ...] = ()
    # See `vector2.data.database.errors.explanations`.
    rules: tuple[tuple[str, int, str], ...] = ()
    taken: str = ""
    stale: str = ""
    in_use: str = ""
    # Seconds of the transaction, `[database] transaction_timeout`.
    timeout: float = 10.0
    table: str = ""


def plan_row(select: Select[Any], where: str, public: bool, timeout: float = 10.0) -> RowPlan:
    from vector2.data.database.errors import explanations
    from vector2.data.tenant import check_mapping
    meta = meta_of(select.model)
    if meta.encrypted:
        raise StartupError(f"{where}: {meta.cls.__name__} has Encrypted() fields, which a route without Python cannot open")
    check_mapping(meta)
    action = select.action or "get"
    name = meta.cls.__name__
    if select.sorts or select.filters or select.most is not None or select.locking:
        raise StartupError(f"{where}: .{action}() is one row by its key. Take out .order, .filter, .limit and .lock")
    if select.route.replica:
        raise StartupError(f"{where}: .{action}() reads the primary. Take out replica=True")
    declared = select.conditions
    if action == "create" and declared:
        raise StartupError(f"{where}: a new row fits no condition. Take out .where(...)")
    if action == "delete" and select.shown:
        raise StartupError(f"{where}: a delete answers null. Take out .only(...)")
    if action in ("create", "update") and hasattr(meta.cls, "__post_init__"):
        # `db.add` and `db.update` run it on every row. Rust would leave it out.
        raise StartupError(
            f"{where}: {meta.cls.__name__} has __post_init__, which a declared write without Python "
            "would not run. Use a @command"
        )
    select = _scoped(select, meta, where, public)
    shapes = {field.name: field for field in meta._read[0]}
    uses_tenant = bool(meta.tenant_name)
    for compare in _compares(select.conditions):
        if is_tenant(compare.value):
            if public:
                raise StartupError(f"{where} uses Caller.tenant, but a public route has no caller")
            if shapes[compare.column.name].shape.kind != "str" or compare.sign != "=":
                raise StartupError(f"{where}: compare Caller.tenant with == and a str field")
            uses_tenant = True
    shown = [] if action == "delete" else [column.name for column in select.shown] or list(meta.columns)
    if len(set(shown)) != len(shown):
        raise StartupError(f"{where} shows a field twice")
    returning = ", ".join(map(quoted, shown))
    plan = dict(
        kind=action,
        shown=[shapes[field] for field in shown],
        missing=f"there is no such {name}",
        tenant=uses_tenant,
        method=_METHODS[action],
        key=shapes[meta.key.name],
    )
    if select.view is not None:
        return _view(select, meta, where, public, plan)
    if action == "get":
        params: list[Source] = []
        conditions = _where(select, meta, params)
        statement = f"SELECT {returning} FROM {quoted(meta.table)} WHERE {conditions}"
        return RowPlan(statement=statement, params=params, **plan)
    rules, taken = explanations(meta)
    plan |= dict(
        rules=tuple(rules), taken=taken, timeout=timeout, table=meta.table,
        stale=f"this {name} was changed by somebody else since it was read. Read it again",
        in_use=f"this {name} is still in use",
    )
    writes = _writable(select.writes, meta, where, action, declared)
    if action == "create":
        return _create(meta, where, writes, shapes, returning, plan)
    params = []
    if action == "update":
        sets = []
        fields = []
        for i, column in enumerate(writes):
            params.append(("sent", i))
            params.append(("field", i))
            sets.append(f"{quoted(column)} = CASE WHEN ${len(params) - 1} THEN ${len(params)} ELSE {quoted(column)} END")
            fields.append(dataclasses.replace(shapes[column], required=False))
        sql = f"UPDATE {quoted(meta.table)} SET {', '.join(sets)}"
    elif meta.soft_name:
        # A soft delete marks the row. The conditions skip rows that are marked already.
        sql = f"UPDATE {quoted(meta.table)} SET {quoted(meta.soft_name)} = now()"
        fields = []
    else:
        sql = f"DELETE FROM {quoted(meta.table)}"
        fields = []
    version = meta.version_name
    if version:
        sql += f", {quoted(version)} = {quoted(version)} + 1" if action == "update" or meta.soft_name else ""
    sql += f" WHERE {_where(select, meta, params)}"
    query: tuple[FieldShape, ...] = ()
    version_at = None
    exists = None
    exists_params: list[Source] = []
    if version:
        if action == "update":
            version_at = len(fields)
            fields.append(dataclasses.replace(shapes[version], required=True))
            params.append(("field", version_at))
        else:
            query = (dataclasses.replace(shapes[version], required=True),)
            params.append(("query", 0))
        sql += f" AND {quoted(version)} = ${len(params)}"
        exists = f"SELECT 1 FROM {quoted(meta.table)} WHERE {_where(select, meta, exists_params)}"
    if returning:
        sql += f" RETURNING {returning}"
    return RowPlan(
        statement=sql,
        params=params,
        body=Shape("object", fields=tuple(fields), build=dict) if fields else None,
        query=query,
        defaults=(None,) * len(fields),
        version_at=version_at,
        exists=exists,
        exists_params=tuple(exists_params),
        refs=_refs(meta, where, writes),
        **plan,
    )


def _view(select: Select[Any], meta: Meta, where: str, public: bool, plan: dict) -> RowPlan:
    """The row with its children, `query(Order).get(OrderFull)`."""
    from vector2.data.view import TENANT, view_of
    assert select.view is not None
    view = view_of(select.view)
    if view.root is not meta:
        raise StartupError(f"{where}: {view.cls.__name__} loads a {view.root.cls.__name__}, not a {meta.cls.__name__}")
    if select.shown:
        raise StartupError(f"{where}: {view.cls.__name__} says what to show. Take out .only(...)")
    if view.tenant_meta is not None and public:
        raise StartupError(f"{where}: a tenant route needs a caller")
    marks: list[str] = []
    columns = view.columns_sql(marks, scoped=True, hidden=True)
    assert all(mark == TENANT for mark in marks)
    params: list[Source] = [("tenant",) for _ in marks]
    conditions = _where(select, meta, params)
    plan |= dict(shown=list(view.shape.fields), tenant=plan["tenant"] or view.tenant_meta is not None)
    return RowPlan(statement=f"SELECT {columns} FROM {quoted(meta.table)} r WHERE {conditions}", params=params, **plan)


def _create(
    meta: Meta, where: str, writes: list[str], shapes: dict[str, FieldShape], returning: str, plan: dict,
) -> RowPlan:
    defaults = {field.name: field for field in dataclasses.fields(meta.cls)}
    names: list[str] = []
    params: list[Source] = []
    body: list[FieldShape] = []
    fixed: list[Any] = []
    for column in meta.columns.values():
        here = f"{meta.cls.__name__}.{column.name}"
        if column.name == meta.tenant_name:
            source: Source = ("tenant",)
        elif column.name in writes:
            # A str key is given by the client, its None only marks it as the key.
            default = dataclasses.MISSING if column.made else _default(defaults[column.name], here, where)
            required = default is dataclasses.MISSING
            if not required and default is None and not column.nullable:
                raise StartupError(f"{where}: {here} has the default None, but it is no `| None`")
            source = ("field", len(body))
            body.append(dataclasses.replace(shapes[column.name], required=required))
            fixed.append(None if required else default)
        elif column.made == "key" and column.sql_type == "uuid":
            source = ("uuid",)
        elif column.made == "key" and column.sql_type == "text":
            raise StartupError(f"{where}: the key {here} is a str, which the client gives. List it in .create(...)")
        elif column.made or column.soft:
            continue  # the database knows it, or it is NULL
        else:
            default = _default(defaults[column.name], here, where)
            if default is dataclasses.MISSING:
                raise StartupError(f"{where}: {here} has no default, so list it in .create(...)")
            if default is None:
                if not column.nullable:
                    raise StartupError(f"{where}: {here} has the default None, but it is no `| None`")
                continue
            if column.is_json:
                raise StartupError(f"{where}: {here} is stored as JSON, which a declared write cannot fill. Use a @command")
            if column.ref and meta.target(column).tenant_name:
                raise StartupError(f"{where}: {here} has a default reference. List it, or use a @command")
            source = ("fixed", default)
        names.append(column.name)
        params.append(source)
    places = ", ".join(f"${i + 1}" for i in range(len(params)))
    into = f"({', '.join(map(quoted, names))}) VALUES ({places})" if names else "DEFAULT VALUES"
    statement = f"INSERT INTO {quoted(meta.table)} {into} RETURNING {returning}"
    refs = _refs(meta, where, writes)
    if meta.key.sql_type == "text" and any(meta.target(meta.columns[writes[i]]).table == meta.table for i, *_ in refs):
        # Python lets a new row point to itself. That check needs Python.
        raise StartupError(f"{where}: a new row with a str key may point to itself. Use a @command")
    return RowPlan(
        statement=statement,
        params=params,
        body=Shape("object", fields=tuple(body), build=dict),
        defaults=tuple(fixed),
        refs=refs,
        **plan,
    )


def _writable(columns: tuple[Column, ...], meta: Meta, where: str, action: str, declared: tuple) -> list[str]:
    """The names of the fields that a client may send, checked."""
    names = [column.name for column in columns]
    if action == "delete":
        if names:
            raise StartupError(f"{where}: .delete() takes no fields")
        return names
    if not names:
        raise StartupError(f"{where}: name the fields that a client may send: .{action}(Order.name, ...)")
    if len(set(names)) != len(names):
        raise StartupError(f"{where} names a field twice")
    conditioned = {column.name for condition in declared for column in condition.columns()}
    for name in names:
        column = meta.columns[name]
        here = f"{meta.cls.__name__}.{name}"
        if name == meta.tenant_name:
            raise StartupError(f"{where}: {here} is the tenant, which the server fills from the caller")
        if column.made == "key" and (action == "update" or column.sql_type != "text"):
            raise StartupError(f"{where}: {here} is the key, which a client cannot {'change' if action == 'update' else 'choose'}")
        if column.made in ("now", "version") or column.soft:
            raise StartupError(f"{where}: {here} is filled by the engine, not by a client")
        if column.is_json:
            raise StartupError(f"{where}: {here} is stored as JSON, which a declared write cannot take. Use a @command")
        if name in conditioned:
            raise StartupError(f"{where}: {here} is in .where(...), so a client cannot change it")
    return names


def _refs(meta: Meta, where: str, writes: list[str]) -> tuple[tuple[int, str, str], ...]:
    """A reference to a tenant model is checked in the tenant, and the row is
    held until the write is done, as `db._write_refs` does it."""
    refs = []
    for i, name in enumerate(writes):
        column = meta.columns[name]
        if not column.ref:
            continue
        target = meta.target(column)
        if target.tenant_name:
            sql = (
                f"SELECT 1 FROM {quoted(target.table)} WHERE {quoted(target.key.name)} = $1 "
                f"AND {quoted(target.tenant_name)} = $2 FOR SHARE"
            )
            refs.append((i, sql, f"there is no such {target.cls.__name__}"))
    return tuple(refs)


def _default(field: dataclasses.Field, here: str, where: str) -> Any:
    if field.default_factory is not dataclasses.MISSING:
        raise StartupError(f"{where}: {here} has a default_factory, which a declared write cannot run. Use a @command")
    return field.default


def _scoped(select: Select[Any], meta: Meta, where: str, public: bool) -> Select[Any]:
    """The tenant and the soft delete, exactly as `plan_page` adds them."""
    if meta.tenant_name:
        from vector2.core.unit import Caller
        if public:
            raise StartupError(f"{where}: a tenant route needs a caller")
        select = select.where(getattr(meta.cls, meta.tenant_name) == Caller.tenant)
    if meta.soft_name:
        select = select.where(getattr(meta.cls, meta.soft_name) == None)  # noqa: E711 (renders IS NULL)
    return select


def _where(select: Select[Any], meta: Meta, params: list[Source]) -> str:
    """`"id" = $1` and the conditions of the declaration."""

    def place(value: Any) -> str:
        if value is KEY:
            params.append(("key",))
        elif is_tenant(value):
            params.append(("tenant",))
        else:
            params.append(("fixed", value))
        return f"${len(params)}"

    key = getattr(meta.cls, meta.key.name) == KEY
    return " AND ".join(condition.render(place) for condition in (key, *select.conditions))
