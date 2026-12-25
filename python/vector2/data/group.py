"""Sum, average, min, max and group by, as a dataclass.

    @dataclass
    class ByState:
        state: str                                      # no mark: a group column
        orders: Annotated[int, CountRows()]
        total: Annotated[Decimal, Sum(Order.total)]

    rows = await db.group(ByState, Select(Order).where(Order.paid == True))

One number is shorter: `await db.sum(Order.total, select)`, also `avg`, `min`,
`max`. Each database computes the groups; averages are sum / count in Python,
so decimals stay exact.
"""

import dataclasses
import functools
import typing
from dataclasses import dataclass
from decimal import Context, Decimal
from typing import Annotated, Any

from vector2.core.errors import DatabaseError, StartupError
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.data.model import Meta, _rules, meta_of
from vector2.data.port import codec
from vector2.data.select import Column, Select

# Groups of a query without `.limit()`. More is an error, as for `db.all`.
MOST_GROUPS = 1000
_ADDABLE = ("int", "float", "decimal")
_ORDERED = ("int", "float", "decimal", "str", "date", "datetime")
# An average has no exact form, so it gets this many digits.
_AVERAGE = Context(prec=34)


@dataclass(frozen=True, slots=True, eq=False)
class CountRows:
    """How many rows the group has. The field is an int."""


@dataclass(frozen=True, slots=True, eq=False)
class Sum:
    column: Column


@dataclass(frozen=True, slots=True, eq=False)
class Avg:
    column: Column


@dataclass(frozen=True, slots=True, eq=False)
class Min:
    column: Column


@dataclass(frozen=True, slots=True, eq=False)
class Max:
    column: Column


_MARKS = (CountRows, Sum, Avg, Min, Max)


@dataclass(frozen=True, slots=True)
class Grouping:
    """What an adapter computes: the group columns, then `parts` as (function, column)."""

    by: tuple[str, ...]
    parts: tuple[tuple[str, str | None], ...]
    # The most groups to read.
    rows: int


@dataclass(frozen=True, slots=True)
class _Field:
    name: str
    mark: Any  # None for a group column
    shape: Shape


@dataclass(frozen=True, slots=True)
class View:
    result: type
    meta: Meta
    fields: tuple[_Field, ...]

    @property
    def by(self) -> tuple[str, ...]:
        return tuple(field.name for field in self.fields if field.mark is None)

    def parts(self) -> tuple[tuple[str, str | None], ...]:
        found: dict[tuple[str, str | None], None] = {}
        for field in self.fields:
            for part in _needs(field.mark):
                found[part] = None
        return tuple(found)


def _needs(mark: Any) -> tuple[tuple[str, str | None], ...]:
    match mark:
        case None:
            return ()
        case CountRows():
            return (("count", None),)
        case Sum(column=column) | Avg(column=column):
            # The count says whether there was anything to add.
            return (("sum", column.name), ("count", column.name))
        case Min(column=column):
            return (("min", column.name),)
        case Max(column=column):
            return (("max", column.name),)


def _column_shape(meta: Meta, name: str) -> Shape:
    return next(field.shape for field in meta._read[0] if field.name == name)


@functools.lru_cache(maxsize=256)
def view_of(result: type, model: type) -> View:
    """Checks a result class against the columns, once."""
    meta = meta_of(model)
    here = getattr(result, "__name__", str(result))
    if not isinstance(result, type) or not dataclasses.is_dataclass(result):
        raise StartupError(f"{here}: a group result is a dataclass")
    found = hints(result, here)
    fields = []
    for field in dataclasses.fields(result):
        place = f"{here}.{field.name}"
        hint = found[field.name]
        marks = [rule for rule in _rules(hint) if isinstance(rule, _MARKS)]
        if any(rule in _MARKS for rule in _rules(hint)):
            raise StartupError(f"{place}: write the mark with brackets, such as CountRows()")
        if len(marks) > 1:
            raise StartupError(f"{place} has more than one of CountRows, Sum, Avg, Min, Max")
        shape = shape_of(hint, place)
        mark = marks[0] if marks else None
        _check(meta, place, field.name, mark, shape)
        fields.append(_Field(field.name, mark, shape))
    view = View(result, meta, tuple(fields))
    if not any(field.mark for field in fields):
        raise StartupError(f"{here} needs a CountRows, Sum, Avg, Min or Max field")
    _check_optional(view, here)
    return view


def _check(meta: Meta, place: str, name: str, mark: Any, shape: Shape) -> None:
    if mark is None:
        if name not in meta.columns:
            raise StartupError(
                f"{place}: {meta.cls.__name__} has no field {name!r}. A field without a mark is a group column"
            )
        column = _column_shape(meta, name)
        _usable(meta, name, place)
        if not _reads(shape, column):
            raise StartupError(f"{place}: has another type than {meta.cls.__name__}.{name}")
        if column.nullable and not shape.nullable:
            raise StartupError(f"{place}: the column may be NULL, so write `| None`")
        return
    if isinstance(mark, CountRows):
        if shape.kind != "int":
            raise StartupError(f"{place}: CountRows() is an int")
        return
    kind = _kind_of(meta, mark.column, place)
    function = type(mark)
    if function in (Sum, Avg) and kind not in _ADDABLE:
        raise StartupError(f"{place}: {function.__name__} takes an int, float or decimal column")
    if function in (Min, Max) and kind not in _ORDERED:
        raise StartupError(f"{place}: {function.__name__} takes a number, str, date or datetime column")
    wanted = "float" if function is Avg and kind == "int" else kind
    if shape.kind != wanted:
        raise StartupError(f"{place}: {function.__name__} of this column is a {_name(wanted)}")


def _reads(shape: Shape, column: Shape) -> bool:
    """Whether a field of this type holds what the column holds. A choice may be read as its str or int."""
    if column.kind != "choice":
        return shape.kind == column.kind
    if shape.kind == "choice":
        return shape.build.keys() == column.build.keys()
    return shape.kind in ("str", "int") and all(type(value).__name__ == shape.kind for value in column.build)


def _kind_of(meta: Meta, column: object, place: str) -> str:
    if not isinstance(column, Column) or column.model is not meta.cls:
        raise StartupError(f"{place}: the column must belong to {meta.cls.__name__}")
    _usable(meta, column.name, place)
    return _column_shape(meta, column.name).kind


def _usable(meta: Meta, name: str, place: str) -> None:
    about = meta.columns[name]
    if about.encrypted:
        raise StartupError(f"{place}: {meta.cls.__name__}.{name} is Encrypted(), so it cannot be grouped or counted up")
    if about.is_json:
        raise StartupError(f"{place}: {meta.cls.__name__}.{name} is stored as JSON, so it cannot be grouped or counted up")


def _name(kind: str) -> str:
    return "Decimal" if kind == "decimal" else kind


def _check_optional(view: View, here: str) -> None:
    """Where the answer can be nothing, the field must say so."""
    for field in view.fields:
        if field.mark is None or isinstance(field.mark, CountRows) or field.shape.nullable:
            continue
        column = field.mark.column.name
        if not view.by or view.meta.columns[column].nullable:
            why = "without group columns there may be no rows" if not view.by else "the column may be NULL"
            raise StartupError(f"{here}.{field.name}: {why}, so write `| None`")


def grouped_select(select: Select[Any], view: View) -> Grouping:
    """The part of the query that the groups decide: its sorts and its limit."""
    if select.locking:
        raise TypeError("a group takes no lock")
    by = view.by
    for sort in select.sorts:
        if sort.column.name not in by:
            raise TypeError(f"a group can be sorted by its group columns only, not {sort.column!r}")
    return Grouping(by, view.parts(), select.most or MOST_GROUPS + 1)


def order_of(select: Select[Any], grouping: Grouping) -> list[tuple[str, bool]]:
    """The sorts, then the other group columns, so that the order is always the same."""
    found = {sort.column.name: sort.down for sort in select.sorts}
    for name in grouping.by:
        found.setdefault(name, False)
    return list(found.items())


def rows_of(view: View, grouping: Grouping, rows: list[dict[str, Any]], limited: bool) -> list[Any]:
    """The answers of the database, `g0..` and `a0..`, as the result class."""
    if not limited and len(rows) > MOST_GROUPS:
        raise DatabaseError(f"more than {MOST_GROUPS} groups. Add .limit(...) to the query")
    at = {part: f"a{i}" for i, part in enumerate(grouping.parts)}
    return [view.result(**{field.name: _value(view, field, row, at) for field in view.fields}) for row in rows]


def _value(view: View, field: _Field, row: dict[str, Any], at: dict) -> Any:
    meta, mark = view.meta, field.mark
    if mark is None:
        found = _plain(meta, field.name, row[f"g{view.by.index(field.name)}"])
        return field.shape.build.get(found, found) if field.shape.kind == "choice" and found is not None else found
    if isinstance(mark, CountRows):
        return int(row[at["count", None]])
    name = mark.column.name
    if isinstance(mark, Min | Max):
        return _plain(meta, name, row[at[type(mark).__name__.lower(), name]])
    count = int(row[at["count", name]])
    if not count:
        return None
    total = _plain(meta, name, row[at["sum", name]])
    if isinstance(mark, Sum):
        return total
    if isinstance(total, Decimal):
        return _AVERAGE.divide(total, Decimal(count))
    return total / count


def _plain(meta: Meta, name: str, value: Any) -> Any:
    return codec.from_column(meta.cls, name, meta.columns[name].sql_type, value)


def zero(shape_kind: str) -> Any:
    return {"int": 0, "float": 0.0, "decimal": Decimal(0)}[shape_kind]


def one(function: type, column: Column) -> type:
    """A result class with one number, for `db.sum` and its brothers."""
    return _one(function, column.model, column.name)


@functools.lru_cache(maxsize=256)
def _one(function: type, model: type, name: str) -> type:
    meta = meta_of(model)
    if name not in meta.columns:
        raise TypeError(f"{model.__name__} has no field {name!r}")
    column = getattr(model, name)
    kind = _column_shape(meta, name).kind
    plain = {"int": int, "float": float, "decimal": Decimal, "str": str}.get(kind)
    if plain is None:
        import datetime

        plain = {"date": datetime.date, "datetime": datetime.datetime}.get(kind, int)
    if function is Avg and kind == "int":
        plain = float
    return dataclasses.make_dataclass("Number", [("value", Annotated[plain | None, function(column)])], frozen=True)
