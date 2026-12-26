"""The conditions of a statement: its values, the tenant, soft delete and locks."""

from typing import Any

from vector2.data.model import Meta, Model, meta_of, quoted
from vector2.data.select import Given, Place, Select, is_tenant
from vector2.data.soft import hides_deleted
from vector2.data.tx import current


TENANT_HINT = (
    "Caller.tenant works only in a page. In db.sql write the tenant as a value: "
    "take caller: Caller in the route and write {caller.tenant}"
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


def _need_transaction(what: str) -> None:
    handle = current()
    if handle is None or handle.tx.ended:
        raise TypeError(
            f"{what} needs a transaction, else the lock ends at once. "
            "Use it in a @command or in `async with db.transaction():`"
        )
