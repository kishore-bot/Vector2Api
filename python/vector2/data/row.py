"""Routes for one row by its key, which the engine answers without Python:

    @unit
    class Orders:
        one = query(Order).get()                  # GET /orders/{id}

Like a page, every statement is written here, once, at startup. Rust only
binds the values of a request and runs it. The tenant of the caller and the
soft delete are part of every statement, as in a page.
"""

from dataclasses import dataclass
from typing import Any

from vector2.core.errors import StartupError
from vector2.core.types import FieldShape
from vector2.data.model import Meta, meta_of, quoted
from vector2.data.page import _compares
from vector2.data.select import Select, is_tenant

# Where the value of a `$n` comes from, read by Rust (`Source` in v2-db):
#   ("key",)          the key in the path
#   ("tenant",)       the tenant of the caller
#   ("fixed", value)  a value of the declaration
type Source = tuple[Any, ...]


class _Key:
    """Stands for the key of the path in a condition."""

    def __repr__(self) -> str:
        return "<the key in the path>"


KEY = _Key()


@dataclass(frozen=True, slots=True)
class RowPlan:
    """Read by the Rust side, except `method`, `key` and `body`."""

    kind: str
    statement: str
    params: list[Source]
    shown: list[FieldShape]
    # The answer when no row fits.
    missing: str
    # The caller must have a tenant, else 403 as in `vector2.data.tenant.scope`.
    tenant: bool
    method: str
    key: FieldShape


def plan_row(select: Select[Any], where: str, public: bool) -> RowPlan:
    from vector2.data.tenant import check_mapping
    meta = meta_of(select.model)
    check_mapping(meta)
    action = select.action
    if select.sorts or select.filters or select.most is not None or select.locking:
        raise StartupError(f"{where}: .{action}() is one row by its key. Take out .order, .filter, .limit and .lock")
    if select.route.replica:
        raise StartupError(f"{where}: .{action}() reads the primary. Take out replica=True")
    select = _scoped(select, meta, where, public)
    shapes = {field.name: field for field in meta._read[0]}
    uses_tenant = False
    for compare in _compares(select.conditions):
        if is_tenant(compare.value):
            if public:
                raise StartupError(f"{where} uses Caller.tenant, but a public route has no caller")
            if shapes[compare.column.name].shape.kind != "str" or compare.sign != "=":
                raise StartupError(f"{where}: compare Caller.tenant with == and a str field")
            uses_tenant = True
    shown = [column.name for column in select.shown] or list(meta.columns)
    if len(set(shown)) != len(shown):
        raise StartupError(f"{where} shows a field twice")
    params: list[Source] = []
    conditions = _where(select, meta, params)
    statement = f"SELECT {', '.join(map(quoted, shown))} FROM {quoted(meta.table)} WHERE {conditions}"
    return RowPlan(
        kind=action or "get",
        statement=statement,
        params=params,
        shown=[shapes[name] for name in shown],
        missing=f"there is no such {meta.cls.__name__}",
        tenant=uses_tenant,
        method="GET",
        key=shapes[meta.key.name],
    )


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
