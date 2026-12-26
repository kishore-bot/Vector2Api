"""The words that read: find, get, count, group, page, and desc/asc for a name.
At startup each one records a step and returns a stand-in for its result."""

from collections.abc import Sequence
from typing import Any, overload

from vector2.db import lower, steps as s
from vector2.db.column import Column, Sort
from vector2.db.conditions import Condition, SubFind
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
def find(column: Column, *, where: Where = ()) -> Any: ...
def find(model: Any, *, where: Any = (), order: Any = (), limit: Any = None, lock: bool = False) -> Any:
    """The rows of `model` that match `where`, in the order of `order`. Given a column
    (`find(Project.id, where=...)`) it is a list of values for `in_(...)` in the same statement."""
    if isinstance(model, Column):
        if _given(order) or limit is not None or lock:
            raise TypeError("find(column, ...) takes only where=[...]: order, limit and lock belong to find(Model, ...)")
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
    return RowsRef(recorder.add(step), model)


def get[M: Model](model: type[M], key: object, *, lock: bool = False) -> M:
    """The row with this key. A missing row is NotFound (404)."""
    recorder = current("get")
    decl_of(model)
    return RowStand(recorder.add(s.Get(model, plain(key), lock)), model)


def count(model: type[Model], *, where: Where = ()) -> int:
    """How many rows of `model` match `where`."""
    recorder = current("count")
    decl_of(model)
    step = s.Count(model, lower.where("count", model, where))
    return Stand(Counted(recorder.add(step)))  # type: ignore[return-value]


def group[R](result: type[R], *, where: Where = (), order: Order = (), limit: int | None = None) -> list[R]:
    """Numbers for each group, as the result class says (`CountRows`, `Sum`, ...)."""
    recorder = current("group")
    model, by, measures = group_spec(result)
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


def page[M: Model](model: type[M], *, where: Where = (), order: Order = (), size: int,
                   cursor: str | None = None) -> Page[M]:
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
    return PageRef(recorder.add(step), model)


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
