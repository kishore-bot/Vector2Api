"""Pages: queries in a unit that the engine serves as routes, without Python.

Every statement a page can need is written here, once, at startup. Rust picks
one for each request: with or without each filter, and with or without a
cursor.
"""

import dataclasses
import inspect
from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any

from vector2.core.errors import StartupError
from vector2.data.model import meta_of, quoted
from vector2.data.select import Both, Compare, Condition, In, Like, Not, Select, Sort, is_tenant
from vector2.core.types import FieldShape, Shape

# Every filter doubles the number of statements.
MOST_FILTERS = 6
# A cursor travels in the query string, which has room for 1,024 bytes.
CURSOR_TEXT = 512
NAMES = ("limit", "cursor")


@dataclass(frozen=True, slots=True)
class PagePlan:
    """Read by the Rust side."""

    # By the bits: filter `i` is `1 << i`, a cursor the bit after the filters.
    statements: list[str]
    # The values of the conditions. None where the tenant goes.
    values: list[Any]
    tenant_at: list[int]
    filters: int
    size: int
    shown: list[FieldShape]
    # The place of each sort value in a row, and its shape.
    cursor: list[tuple[int, Shape]]
    replica: bool = False


def plan_page(select: Select[Any], where: str, public: bool) -> PagePlan:
    from vector2.data.tenant import check_mapping
    meta = meta_of(select.model)
    check_mapping(meta)
    if meta.tenant_name:
        from vector2.core.unit import Caller
        if public:
            raise StartupError(f"{where}: a tenant page needs a caller")
        select = select.where(getattr(meta.cls, meta.tenant_name) == Caller.tenant)
    if meta.soft_name:
        # Deleted rows stay out of engine-served pages too, as they do in every other read.
        select = select.where(getattr(meta.cls, meta.soft_name) == None)  # noqa: E711 (renders IS NULL)
    columns = meta.columns
    shapes = {field.name: field for field in meta._read[0]}
    if select.locking:
        raise StartupError(f"{where}: a page cannot lock rows")
    if len(select.filters) > MOST_FILTERS:
        raise StartupError(f"{where} has more than {MOST_FILTERS} filters")
    for column in select.filters:
        if columns[column.name].is_json:
            raise StartupError(f"{where}: {column!r} is stored as JSON, so it cannot be a filter")
        if column.name in NAMES:
            raise StartupError(f"{where}: a filter cannot be called {column.name}, a page uses that name")
    if len({column.name for column in select.filters}) != len(select.filters):
        raise StartupError(f"{where} has a filter twice")
    sorts = select.all_sorts()
    text = 0
    for sort in sorts:
        about = columns[sort.column.name]
        if about.nullable or about.is_json:
            kind = "can be None" if about.nullable else "is stored as JSON"
            raise StartupError(
                f"{where} is sorted by {sort.column!r}, which {kind}. A page can only go on "
                "after a row whose sort values are known"
            )
        shape = shapes[sort.column.name].shape
        text += shape.max if shape.kind == "str" else 40
    if text > CURSOR_TEXT:
        raise StartupError(
            f"{where}: the sort values of a row may be {text} bytes long, more than a cursor can "
            f"hold ({CURSOR_TEXT}). Sort by shorter fields, or give them a MaxLen"
        )
    for compare in _compares(select.conditions):
        if is_tenant(compare.value):
            if public:
                raise StartupError(f"{where} uses Caller.tenant, but a public route has no caller")
            if shapes[compare.column.name].shape.kind != "str" or compare.sign != "=":
                raise StartupError(f"{where}: compare Caller.tenant with == and a str field")
    shown = [column.name for column in select.shown] or list(columns)
    if len(set(shown)) != len(shown):
        raise StartupError(f"{where} shows a field twice")
    picked = shown + [sort.column.name for sort in sorts if sort.column.name not in shown]

    values: list[Any] = []
    tenant_at: list[int] = []

    def place(value: Any) -> str:
        if is_tenant(value):
            tenant_at.append(len(values))
            value = None
        values.append(value)
        return f"${len(values)}"

    fixed = [condition.render(place) for condition in select.conditions]
    head = f"SELECT {', '.join(map(quoted, picked))} FROM {quoted(meta.table)}"
    order = ", ".join(f"{quoted(s.column.name)}{' DESC' if s.down else ''}" for s in sorts)
    statements = []
    count = len(select.filters)
    for bits in range(1 << (count + 1)):
        parts = list(fixed)
        at = len(values)
        for i, column in enumerate(select.filters):
            if bits & 1 << i:
                at += 1
                parts.append(f"{quoted(column.name)} = ${at}")
        if bits & 1 << count:
            parts.append(_after(sorts, [f"${at + 1 + i}" for i in range(len(sorts))]))
            at += len(sorts)
        where_sql = f" WHERE {' AND '.join(parts)}" if parts else ""
        statements.append(f"{head}{where_sql} ORDER BY {order} LIMIT ${at + 1}")
    return PagePlan(
        replica=select.route.replica,
        statements=statements,
        values=values,
        tenant_at=tenant_at,
        filters=count,
        size=select.size or 1,
        shown=[shapes[name] for name in shown],
        cursor=[(picked.index(s.column.name), shapes[s.column.name].shape) for s in sorts],
    )


def filter_shape(select: Select[Any], name: str) -> Shape:
    """What a client may send for a filter: a value of the field, never None."""
    shape = next(f.shape for f in meta_of(select.model)._read[0] if f.name == name)
    return dataclasses.replace(shape, nullable=False)


def _after(sorts: list[Sort], places: list[str]) -> str:
    """The rows after the one with these sort values."""
    names = [quoted(sort.column.name) for sort in sorts]
    signs = ["<" if sort.down else ">" for sort in sorts]
    if len(sorts) == 1:
        return f"{names[0]} {signs[0]} {places[0]}"
    if len(set(signs)) == 1:
        return f"({', '.join(names)}) {signs[0]} ({', '.join(places)})"
    # Mixed ways: the first that differs decides.
    ways = []
    for i in range(len(sorts)):
        same = [f"{names[j]} = {places[j]}" for j in range(i)]
        ways.append(" AND ".join([*same, f"{names[i]} {signs[i]} {places[i]}"]))
    return "(" + " OR ".join(f"({way})" for way in ways) + ")"


def _compares(conditions: tuple[Condition, ...]) -> Iterator[Compare]:
    for condition in conditions:
        match condition:
            case Compare():
                yield condition
            case Both(left=left, right=right):
                yield from _compares((left, right))
            case Not(inner=inner):
                yield from _compares((inner,))
            case In(values=values) if any(map(is_tenant, values)):
                raise StartupError("Caller.tenant cannot be in a list. Use == Caller.tenant")
            case In() | Like():
                pass


def pages_of(cls: type) -> list[tuple[str, Select[Any]]]:
    """Queries that stand in the class. Each needs `.page()`, else nothing
    would limit its rows, or `.get()`, `.create()`, `.update()` or `.delete()`
    for one row (`vector2.data.row`). A name
    that starts with `_` is only for the code."""
    pages = []
    for name in dir(cls):
        member = inspect.getattr_static(cls, name)
        if not isinstance(member, Select) or name.startswith("_"):
            continue
        if member.size is None and member.action is None:
            raise StartupError(
                f"{cls.__name__}.{name} is a query without .page(), so it would have no limit. "
                f"Add .page(20) to serve it, or call it _{name} to use it only in code"
            )
        pages.append((name, member))
    return pages
