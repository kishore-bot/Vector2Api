"""A row together with its children, read in one query.

    @dataclass
    class TaskFull:
        id: int                                       # the columns of Task
        title: str
        items: Annotated[list[ItemView], Children(Item.task_id)]
        labels: Annotated[list[LabelView], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
        blocked_by: Annotated[list[int], Children(Blocker.task_id, Blocker.blocker_id)]
        comments: Annotated[int, Count(Comment.task_id)]

    full = await db.load(TaskFull, id)                # in code
    one = query(Task).get(TaskFull)                   # a route, answered without Python

The class says what to load. On PostgreSQL it is one SELECT: each list is an
`ARRAY(SELECT ROW(...) ...)`, which Rust reads from its binary form (`record.rs`
in v2-db). Each adapter makes one statement from the same view.

The tenant and the soft delete stand in every part: in the row, the children,
the links and what the links point at. A list longer than its limit (1,000, or
its `MaxLen`) is an error, never a list that is cut off.
"""

import dataclasses
from collections.abc import Iterable
from dataclasses import dataclass
from functools import cached_property
from typing import TYPE_CHECKING, Any

from vector2.core.errors import DatabaseError, StartupError
from vector2.core.types import FieldShape, Shape, hints, shape_of, type_name
from vector2.data.model import ColumnMeta, Meta, Model, _rules, meta_of, quoted
from vector2.data.select import MAX_ROWS, Column, Select, Sort
from vector2.data.soft import hides_deleted
from vector2.data.tenant import check_mapping, scope

if TYPE_CHECKING:
    from vector2.data.db import Db

type By = Column | Sort | Iterable[Column | Sort]


class _Relation:
    """What stands in `Annotated` on a field that is not a column of the row."""

    ref: Column


@dataclass(frozen=True, slots=True)
class Children(_Relation):
    """The rows whose `ref` points at this row, such as `Children(Item.task_id)`.

    The field is a list of a dataclass with columns of that model, or of the
    model itself. With `only` it is a list of that one column. The oldest row
    comes first, unless `by` sorts them."""

    ref: Column
    only: Column | None = None
    by: By = ()


@dataclass(frozen=True, slots=True)
class Through(_Relation):
    """The rows at the other side of a link table:
    `Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)`. `ref`
    points at this row, `to` at the rows of the list. Each comes once."""

    ref: Column
    to: Column
    only: Column | None = None
    by: By = ()


@dataclass(frozen=True, slots=True)
class Count(_Relation):
    """How many rows have a `ref` that points at this row. The field is an int."""

    ref: Column


# The marks for a `$n`: the key of the row, and the tenant of the caller.
KEY = "key"
TENANT = "tenant"


@dataclass(frozen=True, slots=True)
class _Part:
    """One field of the view."""

    name: str
    shape: Shape
    # None for a column of the row itself.
    relation: _Relation | None = None
    # The model of the rows in the list, and of the link or counted rows.
    rows: Meta | None = None
    link: Meta | None = None
    # The columns of an item. For a list of single values it is one.
    columns: tuple[str, ...] = ()
    sorts: tuple[Sort, ...] = ()

    @property
    def most(self) -> int:
        return self.shape.max


class View:
    """What the framework knows about a class with relations."""

    def __init__(self, cls: type):
        here = getattr(cls, "__name__", str(cls))
        if not isinstance(cls, type) or not dataclasses.is_dataclass(cls) or issubclass(cls, Model):
            raise StartupError(f"{here}: a row with its children is a dataclass, not {type_name(cls)}")
        self.cls = cls
        found = hints(cls, here)
        self.shape = shape_of(cls, here)
        relations = {field.name: _relation(found[field.name], f"{here}.{field.name}") for field in self.shape.fields}
        roots = {name: root_of(relation.ref, f"{here}.{name}") for name, relation in relations.items() if relation}
        if not roots:
            raise StartupError(f"{here} has no Children, Through or Count, so there is nothing to load with the row")
        self.root: Meta = next(iter(roots.values()))
        for name, root in roots.items():
            if root is not self.root:
                raise StartupError(
                    f"{here}.{name} belongs to {root.cls.__name__}, but the others to {self.root.cls.__name__}. "
                    "One class loads the children of one row"
                )
        self.parts = [_part(self.root, field, relations[field.name], here) for field in self.shape.fields]
        for meta in self.metas:
            if meta.encrypted:
                raise StartupError(f"{here}: db.load cannot open the Encrypted() fields of {meta.cls.__name__}")

    @cached_property
    def metas(self) -> list[Meta]:
        """Every model that the query reads."""
        found = [self.root]
        for part in self.parts:
            found += [meta for meta in (part.rows, part.link) if meta is not None]
        for meta in found:
            check_mapping(meta)
        return found

    @cached_property
    def tenant_meta(self) -> Meta | None:
        """One of the models that belong to a tenant, if there is any."""
        return next((meta for meta in self.metas if meta.tenant_name), None)

    def columns_sql(self, params: list[str], *, scoped: bool, hidden: bool) -> str:
        """What stands behind SELECT, for a row that is called `r`. Each `$n`
        is added to `params` as KEY or TENANT."""

        def rules(alias: str, meta: Meta) -> str:
            sql = ""
            if scoped and meta.tenant_name:
                params.append(TENANT)
                sql += f" AND {alias}.{quoted(meta.tenant_name)} = ${len(params)}"
            if hidden and meta.soft_name:
                sql += f" AND {alias}.{quoted(meta.soft_name)} IS NULL"
            return sql

        key = f"r.{quoted(self.root.key.name)}"
        found = []
        for part in self.parts:
            if part.relation is None:
                found.append(f"r.{quoted(part.name)}")
                continue
            ref = quoted(part.relation.ref.name)
            if isinstance(part.relation, Count):
                assert part.link
                sql = f"SELECT count(*) FROM {quoted(part.link.table)} l WHERE l.{ref} = {key}{rules('l', part.link)}"
                found.append(f"({sql}) AS {quoted(part.name)}")
                continue
            meta = part.rows
            assert meta
            # The cast says which type Rust gets. It costs nothing when the column has that type.
            values = ", ".join(f"c.{quoted(name)}::{meta.columns[name].sql_type}" for name in part.columns)
            if part.link is None:
                where = f"c.{ref} = {key}"
            else:
                assert isinstance(part.relation, Through)
                where = (
                    f"c.{quoted(meta.key.name)} IN (SELECT l.{quoted(part.relation.to.name)} "
                    f"FROM {quoted(part.link.table)} l WHERE l.{ref} = {key}{rules('l', part.link)})"
                )
            order = ", ".join(f"c.{quoted(sort.column.name)}{' DESC' if sort.down else ''}" for sort in part.sorts)
            sql = (
                f"SELECT ROW({values}) FROM {quoted(meta.table)} c WHERE {where}{rules('c', meta)} "
                f"ORDER BY {order} LIMIT {part.most + 1}"
            )
            found.append(f"ARRAY({sql}) AS {quoted(part.name)}")
        return ", ".join(found)

    def statement(self, *, scoped: bool, hidden: bool) -> tuple[str, tuple[str, ...]]:
        """The SELECT for one row by its key, and what each `$n` is. Made once."""
        found = self._statements.get((scoped, hidden))
        if found is None:
            params: list[str] = []
            columns = self.columns_sql(params, scoped=scoped, hidden=hidden)
            params.append(KEY)
            sql = f"SELECT {columns} FROM {quoted(self.root.table)} r WHERE r.{quoted(self.root.key.name)} = ${len(params)}"
            if scoped and self.root.tenant_name:
                params.append(TENANT)
                sql += f" AND r.{quoted(self.root.tenant_name)} = ${len(params)}"
            if hidden and self.root.soft_name:
                sql += f" AND r.{quoted(self.root.soft_name)} IS NULL"
            found = self._statements[(scoped, hidden)] = (sql, tuple(params))
        return found

    @cached_property
    def _statements(self) -> dict[tuple[bool, bool], tuple[str, tuple[str, ...]]]:
        return {}

    def caller_tenant(self) -> str | None:
        """Validate the model mappings and require a caller for any tenant model."""
        return None if self.tenant_meta is None else scope(self.tenant_meta)

    def query(self, key: object) -> tuple[str, list[Any]]:
        """The statement and its values, for the caller of this request."""
        tenant = self.caller_tenant()
        sql, params = self.statement(scoped=tenant is not None, hidden=hides_deleted())
        return sql, [key if param == KEY else tenant for param in params]


_views: dict[type, View] = {}


def view_of(cls: type) -> View:
    found = _views.get(cls)
    if found is None:
        found = _views[cls] = View(cls)
    return found


def has_relations(cls: type) -> bool:
    """Whether a dataclass says that some of its fields are children."""
    return any(isinstance(rule, _Relation) or _bare(rule) for hint in hints(cls, cls.__name__).values() for rule in _rules(hint))


async def load_in_parts(db: "Db", view: View, key: object) -> Any:
    """Read each part separately, as a reference for checking a compiled view."""
    row = await db.get(view.root.cls, key)
    key = getattr(row, view.root.key.name)
    values = {}
    for part in view.parts:
        relation = part.relation
        if relation is None:
            values[part.name] = getattr(row, part.name)
            continue
        if isinstance(relation, Count):
            values[part.name] = await db.count(Select(relation.ref.model).where(relation.ref == key))
            continue
        assert part.rows
        select = Select(part.rows.cls)
        if isinstance(relation, Through):
            links = await db.all(Select(relation.ref.model).where(relation.ref == key).limit(MAX_ROWS))
            ids = list(dict.fromkeys(getattr(link, relation.to.name) for link in links))
            if not ids:
                values[part.name] = []
                continue
            select = select.where(getattr(part.rows.cls, part.rows.key.name).in_(ids))
        else:
            select = select.where(relation.ref == key)
        rows = await db.all(select.order(*part.sorts).limit(min(part.most + 1, MAX_ROWS)))
        if len(rows) > part.most:
            raise DatabaseError(
                f"column {part.name}: has more than {part.most} rows. Read them in parts, or allow more with MaxLen"
            )
        values[part.name] = [_item(part, row) for row in rows]
    return view.cls(**values)


def _item(part: _Part, row: Any) -> Any:
    item = part.shape.item
    assert item
    if item.kind != "object" or part.relation.only is not None:  # type: ignore[union-attr]
        return getattr(row, part.columns[0])
    if item.build is type(row):
        return row
    return item.build(**{name: getattr(row, name) for name in part.columns})


# The checks. Each mistake is found at startup, with what to write.


def _bare(rule: object) -> bool:
    return isinstance(rule, type) and issubclass(rule, _Relation)


def _relation(hint: Any, here: str) -> _Relation | None:
    rules = _rules(hint)
    for rule in rules:
        if _bare(rule):
            raise StartupError(f"{here}: write {rule.__name__}(...) with the field that points at the row")
    found = [rule for rule in rules if isinstance(rule, _Relation)]
    if len(found) > 1:
        raise StartupError(f"{here} has more than one of Children, Through and Count")
    return found[0] if found else None


def root_of(ref: object, here: str) -> Meta:
    """The model that a reference points at."""
    if not isinstance(ref, Column):
        raise StartupError(f"{here}: name the field that points at the row, such as Item.task_id, not {ref!r}")
    meta = meta_of(ref.model)
    column = meta.columns[ref.name]
    if column.ref is None:
        raise StartupError(f"{here}: {ref!r} is no Ref, so it points at no row")
    return meta.target(column)


def _part(root: Meta, field: FieldShape, relation: _Relation | None, here: str) -> _Part:
    name, shape = field.name, field.shape
    here = f"{here}.{name}"
    if relation is None:
        if name not in root.columns:
            raise StartupError(
                f"{here}: {root.cls.__name__} has no field {name!r}. Use the name of a field, "
                "or say where it comes from with Children, Through or Count"
            )
        _fits(shape, root, name, here)
        return _Part(name, shape)
    link = meta_of(relation.ref.model)
    if isinstance(relation, Count):
        if shape.kind != "int" or shape.nullable:
            raise StartupError(f"{here}: Count(...) suits an int")
        return _Part(name, shape, relation, link=link)
    assert isinstance(relation, Children | Through)
    if shape.kind != "list" or shape.nullable or shape.item is None or shape.item.nullable and relation.only is None:
        raise StartupError(f"{here}: {type(relation).__name__}(...) suits a list, such as list[ItemView]")
    if shape.max >= MAX_ROWS:
        raise StartupError(f"{here}: a list has less than {MAX_ROWS} rows. Lower its MaxLen")
    rows = link
    if isinstance(relation, Through):
        rows = root_of(relation.to, here)
        if relation.to.model is not relation.ref.model:
            raise StartupError(f"{here}: {relation.ref!r} and {relation.to!r} must be fields of one link model")
        if relation.to.name == relation.ref.name:
            raise StartupError(f"{here}: Through(...) needs two fields: one points at the row, the other at the list")
    if relation.only is not None:
        if not isinstance(relation.only, Column) or relation.only.model is not rows.cls:
            raise StartupError(f"{here}: only= is a field of {rows.cls.__name__}, not {relation.only!r}")
        columns = (relation.only.name,)
        _fits(shape.item, rows, columns[0], here)
    else:
        if shape.item.kind != "object":
            raise StartupError(
                f"{here}: a list of single values needs the field to take, such as "
                f"{type(relation).__name__}(..., only={rows.cls.__name__}.{rows.key.name})"
            )
        if not issubclass(shape.item.build, Model) and has_relations(shape.item.build):
            raise StartupError(f"{here}: {shape.item.build.__name__} has children of its own. Load them with a query of their own")
        columns = tuple(item.name for item in shape.item.fields)
        for item in shape.item.fields:
            if item.name not in rows.columns:
                raise StartupError(f"{here}: {rows.cls.__name__} has no field {item.name!r}")
            _fits(item.shape, rows, item.name, f"{shape.item.build.__name__}.{item.name}")
    by = (relation.by,) if isinstance(relation.by, Column | Sort) else tuple(relation.by)
    sorts = [column.asc() if isinstance(column, Column) else column for column in by]
    for sort in sorts:
        if not isinstance(sort, Sort) or sort.column.model is not rows.cls:
            raise StartupError(f"{here}: by= takes fields of {rows.cls.__name__}, not {sort!r}")
        if rows.columns[sort.column.name].is_json:
            raise StartupError(f"{here}: {sort.column!r} is stored as JSON, so it cannot sort")
    # The key at the end, so that equal rows always come in the same order.
    sorts = Select(rows.cls, sorts=tuple(sorts)).all_sorts()
    return _Part(name, shape, relation, rows, link if isinstance(relation, Through) else None, columns, tuple(sorts))


def _fits(shape: Shape, meta: Meta, name: str, here: str) -> None:
    """A field of the class must be able to hold every value of the column."""
    column: ColumnMeta = meta.columns[name]
    theirs = next(field.shape for field in meta._read[0] if field.name == name)
    if column.nullable and not shape.nullable:
        raise StartupError(f"{here}: {meta.cls.__name__}.{name} may be None, so write `| None` here too")
    mine, other = (dataclasses.replace(s, nullable=False) for s in (shape, theirs))
    if mine.kind in ("choice", "list", "object"):
        fits = mine == other
    elif mine.kind == "str" and other.kind == "choice":
        # The values of a Literal are plain texts, those of an Enum are not.
        fits = all(type(value) is str for value in other.build.values())
    else:
        fits = mine.kind == other.kind
    if not fits:
        raise StartupError(f"{here} has another type than {meta.cls.__name__}.{name}")
