"""`load(View, key)`: a row with its children, in one `@db` call.

    @dataclass
    class TaskFull:
        id: int                                          # a column of Task
        title: str
        items: Annotated[list[ItemView], Children(Item.task_id)]
        labels: Annotated[list[LabelView], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
        blocked_by: Annotated[list[int], Children(Blocker.task_id, only=Blocker.blocker_id)]
        comments: Annotated[int, Count(Comment.task_id)]

It becomes the reads that the words make (a `get`, a `find` for each list and a
`count` for each number), so the tenant, the deleted mark and the rules of
`only` hold on every table. A missing row is NotFound. A list comes with the
oldest row first unless `by` says otherwise, and is limited as `find` is."""

import dataclasses
import typing
from typing import Annotated, Any

from vector2.db import lower, steps as s
from vector2.db.column import Column, Sort
from vector2.db.into import fields_of, same
from vector2.db.kinds import unwrap_hint
from vector2.db.recorder import current
from vector2.db.schema import spec_of
from vector2.db.standins import Stand, ViewStand, plain
from vector2.db.values import Counted, Row


@dataclasses.dataclass(frozen=True, slots=True, eq=False)
class Children:
    """The rows whose `ref` points at this row. With `only` the list holds that one column."""

    ref: Column
    only: Column | None = None
    by: Any = ()
    limit: int | None = None


@dataclasses.dataclass(frozen=True, slots=True, eq=False)
class Through:
    """The rows at the other side of a link table: `ref` points at this row, `to` at them."""

    ref: Column
    to: Column
    only: Column | None = None
    by: Any = ()
    limit: int | None = None


@dataclasses.dataclass(frozen=True, slots=True, eq=False)
class Count:
    """How many rows have a `ref` that points at this row. The field is an int."""

    ref: Column


type Relation = Children | Through | Count


def load[V](view: type[V], key: object) -> V:
    """The row with this key and what its class asks for."""
    recorder = current("load")
    columns, relations, root = _parts(view)
    got = recorder.add(s.Get(root, plain(key), False))
    key_name = spec_of(root).key
    for name, hint in columns:
        _column_of_root(view, name, hint, root)
    parts: dict[str, Any] = {name: s.Column(got, root, name) for name, _ in columns}
    for name, (hint, relation) in relations.items():
        parts[name] = _relation(recorder, f"{view.__name__}.{name}", hint, relation, root, key, key_name)
    return ViewStand(view, tuple((found.name, parts[found.name]) for found in dataclasses.fields(view)))  # type: ignore[return-value]


def _parts(view: Any) -> tuple[list[tuple[str, Any]], dict[str, tuple[Any, Relation]], type]:
    """The plain fields, the relations, and the model of the row."""
    if not isinstance(view, type) or not dataclasses.is_dataclass(view):
        raise TypeError("load(View, key) takes a dataclass with the fields of a row and Children, Through or Count")
    hints = typing.get_type_hints(view, include_extras=True)
    columns: list[tuple[str, Any]] = []
    relations: dict[str, tuple[Any, Relation]] = {}
    roots: dict[type, str] = {}
    for found in dataclasses.fields(view):
        hint = hints[found.name]
        marks = [mark for mark in typing.get_args(hint)[1:] if isinstance(mark, Children | Through | Count)] \
            if typing.get_origin(hint) is Annotated else []
        if not marks:
            columns.append((found.name, hint))
            continue
        here = f"{view.__name__}.{found.name}"
        if len(marks) > 1 or not isinstance(marks[0].ref, Column):
            raise TypeError(f"{here} needs one Children, Through or Count whose first value is a column that points at the row")
        relations[found.name] = (hint, marks[0])
        roots.setdefault(_points_at(here, marks[0].ref), here)
    if not relations:
        raise TypeError(f"{view.__name__} has no Children, Through or Count: use get(Model, key, into={view.__name__})")
    if len(roots) != 1:
        raise TypeError(
            f"{view.__name__}: {' and '.join(roots.values())} point at different models "
            f"({', '.join(model.__name__ for model in roots)}). Every relation points at the same row"
        )
    return columns, relations, next(iter(roots))


def _points_at(here: str, ref: Column) -> type:
    """The model that the column `ref` refers to."""
    for found in spec_of(ref.model).fields:
        if found.name == ref.name and found.refers is not None:
            return found.refers
    raise TypeError(f"{here}: {ref.model.__name__}.{ref.name} is not a Ref, so it points at no row. Declare it as Ref[Model]")


def _column_of_root(view: type, name: str, hint: Any, root: type) -> None:
    columns = {found.name for found in dataclasses.fields(root)}
    if name not in columns:
        raise TypeError(
            f"{view.__name__}.{name}: {root.__name__} has no column {name}. Remove it, or say where it comes "
            "from with Children, Through or Count"
        )
    same(f"{view.__name__}.{name}", hint, f"{root.__name__}.{name}", typing.get_type_hints(root, include_extras=True)[name])


def _relation(recorder: Any, here: str, hint: Any, relation: Relation, root: type, key: object, key_name: str) -> Any:
    ref = relation.ref
    lower._own("load", ref.model, ref)
    mine = lower.where("load", ref.model, [ref == key])
    if isinstance(relation, Count):
        if unwrap_hint(hint) != (int, False):
            raise TypeError(f"{here} counts rows, so it is an int (not None): write Annotated[int, Count(...)]")
        return s.Scalar(Counted(recorder.add(s.Count(ref.model, mine))))
    base, nullable = unwrap_hint(hint)
    if typing.get_origin(base) is not list or nullable:
        raise TypeError(f"{here} is a list of rows, so its type is list[View] or, with only=, list[type of the column]")
    item = typing.get_args(base)[0]
    if isinstance(relation, Through):
        target = _points_at(here, relation.to)
        if relation.to.model is not ref.model:
            raise TypeError(f"{here}: Through takes two columns of the link table, not of {relation.to.model.__name__} "
                            f"and {ref.model.__name__}")
        mine = (s.InRows(target, spec_of(target).key, ref.model, relation.to.name, mine),)
    else:
        target = ref.model
    order = _order(here, target, relation.by)
    limit = None if relation.limit is None else plain(relation.limit)
    step = recorder.add(s.Find(target, mine, order, limit, False))
    if relation.only is not None:
        lower._own("load", target, relation.only)
        column = typing.get_type_hints(target, include_extras=True)[relation.only.name]
        same(here, item, f"{target.__name__}.{relation.only.name}", column)
        return s.Column(step, target, relation.only.name)
    view = unwrap_hint(item)[0]
    return s.Rows(step, target, fields_of("load", target, view), False, view)


def _order(here: str, target: type, by: Any) -> tuple[s.Order, ...]:
    """`by=`, then the key, so that equal rows come in the same order on every database."""
    sorts = by if isinstance(by, list | tuple) else (by,)
    for one in sorts:
        column = one.column if isinstance(one, Sort) else one
        if isinstance(column, Column) and column.model is not target:
            raise TypeError(
                f"{here}: by= sorts the rows of the list, so it takes a column of {target.__name__}, "
                f"not {column.model.__name__}.{column.name}"
            )
    order = lower.order("load", target, list(sorts))
    key = spec_of(target).key
    return order if any(found.name == key for found in order) else (*order, s.Order(key, False))
