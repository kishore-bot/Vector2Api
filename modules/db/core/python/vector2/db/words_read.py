"""The words that read: find, get, count, group, page, and desc/asc for a name.
At startup each one records a step and returns a stand-in for its result."""

from collections.abc import Mapping, Sequence
from typing import Any, overload

from vector2.db import lower, steps as s
from vector2.db.column import Column, Sort
from vector2.db.into import fields_of, page_into
from vector2.db.conditions import Both, Condition, Negate, Optional, SubFind
from vector2.db.model import Model, decl_of
from vector2.db.recorder import current
from vector2.db.results import Page, group_spec
from vector2.db.standins import GroupRef, PageRef, RowsRef, RowStand, Stand, plain
from vector2.db.values import Counted

type Where = Condition | Sequence[Condition]
type Order = Sort | Sequence[Sort]


@overload
def find[M: Model](model: type[M], *, where: Where = (), order: Order = (), limit: int | None = None,
                   lock: bool = False) -> list[M]: ...
@overload
def find[V](model: type[Model], *, into: type[V], where: Where = (), order: Order = (), limit: int | None = None,
            lock: bool = False) -> list[V]: ...
@overload
def find(column: Column, *, where: Where = ()) -> Any: ...
def find(model: Any, *, where: Any = (), order: Any = (), limit: Any = None, lock: bool = False,
         into: Any = None) -> Any:
    """The rows of `model` that match `where`, in the order of `order`. Given a column
    (`find(Project.id, where=...)`) it is a list of values for `in_(...)` in the same statement."""
    if isinstance(model, Column):
        if _given(order) or limit is not None or lock or into is not None:
            raise TypeError("find(column, ...) takes only where=[...]: order, limit, lock and into belong to find(Model, ...)")
        items = (where,) if isinstance(where, Condition) else tuple(where)
        return SubFind(model.model, model.name, items)
    recorder = current("find")
    decl_of(model)
    step = s.Find(
        model,
        lower.where("find", model, where),
        lower.order("find", model, order),
        None if limit is None else plain(limit),
        lock,
    )
    if into is not None:
        fields_of("find", model, into)
    return RowsRef(recorder.add(step), model, into)


@overload
def get[M: Model](model: type[M], key: object, *, lock: bool = False) -> M: ...
@overload
def get[V](model: type[Model], key: object, *, into: type[V], lock: bool = False) -> V: ...
def get(model: Any, key: object, *, lock: bool = False, into: Any = None) -> Any:
    """The row with this key. A missing row is NotFound (404)."""
    recorder = current("get")
    decl_of(model)
    if into is not None:
        fields_of("get", model, into)
    return RowStand(recorder.add(s.Get(model, plain(key), lock)), model, into)


def count(model: type[Model], *, where: Where = ()) -> int:
    """How many rows of `model` match `where`."""
    recorder = current("count")
    decl_of(model)
    step = s.Count(model, lower.where("count", model, where))
    return Stand(Counted(recorder.add(step)))  # type: ignore[return-value]


def group[R](
    result: type[R], *, of: type[Model] | None = None, where: Where = (), order: Order = (), limit: int | None = None
) -> list[R]:
    """One row for each group, as the result class says: the fields without a mark
    are what is grouped by, the others are numbers (`CountRows`, `Sum`, ...). `of`
    names the model when nothing else does."""
    recorder = current("group")
    measured, by, measures = group_spec(result)
    model = group_model(result, of, measured, where, by, recorder.names)
    names = (*by, *(measure.name for measure in measures))
    sorts = [order] if isinstance(order, Sort) else list(order)
    places = []
    for sort in sorts:
        if not isinstance(sort, Sort) or sort.name is None or sort.name not in names:
            raise TypeError(f"group(order=...) takes desc(\"name\") of a field of {result.__name__}, not {sort!r}")
        places.append((names.index(sort.name), sort.down))
    step = s.Group(
        model,
        lower.where("group", model, where),
        by,
        measures,
        tuple(places),
        None if limit is None else plain(limit),
    )
    return GroupRef(recorder.add(step), result, names)


def group_model(
    result: type, of: type | None, measured: type | None, where: Any, by: tuple[str, ...], names: Mapping[str, Any]
) -> type:
    """The model of a group: `of=`, else that of a Sum, Avg, Min or Max, else that of
    a column in `where=`, else the only model among `names` (those of the file of the
    function) that has every grouped field."""
    if of is not None:
        decl_of(of)
        if measured is not None and measured is not of:
            raise TypeError(
                f"group({result.__name__}, of={of.__name__}) measures a column of {measured.__name__}. "
                "One group works on one model"
            )
        return of
    if measured is not None:
        return measured
    items = (where,) if isinstance(where, Condition) else where
    for item in items:
        if (found := _column_model(item)) is not None:
            return found
    models = dict.fromkeys(
        value for value in names.values()
        if isinstance(value, type) and value is not Model and issubclass(value, Model)
        and by and all(isinstance(getattr(value, name, None), Column) for name in by)
    )
    if len(models) == 1:
        return next(iter(models))
    found = ", ".join(sorted(model.__name__ for model in models)) or "none"
    raise TypeError(
        f"group({result.__name__}) does not say which model it groups: the models of this file with "
        f"{', '.join(by) or 'these fields'} are {found}. Write group({result.__name__}, of=Model)"
    )


def _column_model(item: Any) -> type | None:
    """The model of the first column of a condition of `where=`."""
    while isinstance(item, Both | Negate | Optional):
        item = item.left if isinstance(item, Both) else item.part
    column = getattr(item, "column", None)
    return column.model if isinstance(column, Column) else None


@overload
def page[M: Model](model: type[M], *, where: Where = (), order: Order = (), size: int,
                   cursor: str | None = None) -> Page[M]: ...
@overload
def page[P](model: type[Model], *, into: type[P], where: Where = (), order: Order = (), size: int,
            cursor: str | None = None) -> P: ...
def page(model: Any, *, where: Any = (), order: Any = (), size: int, cursor: str | None = None,
         into: Any = None) -> Any:
    """One page of rows after `cursor`, and the cursor of the next one."""
    recorder = current("page")
    decl_of(model)
    step = s.Page(
        model,
        lower.where("page", model, where),
        lower.order("page", model, order),
        plain(size),
        plain(cursor),
    )
    paged = None
    if into is not None:
        paged = page_into(model, into)
        fields_of("page", model, paged.view)
    return PageRef(recorder.add(step), model, paged)


def _given(order: Any) -> bool:
    return not (isinstance(order, list | tuple) and not order)


def desc(column: Column | str) -> Sort:
    """Largest first: `Task.id.desc()`, or `desc("total")` for a field of a group result."""
    return _sort(column, True)


def asc(column: Column | str) -> Sort:
    """Smallest first."""
    return _sort(column, False)


def _sort(column: Column | str, down: bool) -> Sort:
    if isinstance(column, str):
        return Sort(None, column, down)
    if not isinstance(column, Column):
        raise TypeError("desc(...) and asc(...) take a column, such as Task.id, or a field name of a group")
    return Sort(column, None, down)
