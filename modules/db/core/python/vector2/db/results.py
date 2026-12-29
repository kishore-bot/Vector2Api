"""The result classes: the marks of a `group` result, and the page of `page`.

    @dataclass(frozen=True, slots=True)
    class ByCustomer:
        customer_id: int                                   # no mark: a group column
        orders: Annotated[int, CountRows()]
        total: Annotated[Decimal, Sum(Order.total)]
"""

import dataclasses
import datetime
import decimal
import typing
from dataclasses import dataclass

from vector2.db.column import Column
from vector2.db.kinds import unwrap_hint
from vector2.db.steps import Measure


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


@dataclass(frozen=True, slots=True, kw_only=True)
class Page[M]:
    """One page: `items`, and `next` (the cursor of the next page, or None at the end)."""

    items: list[M]
    next: str | None


_MEASURES = {Sum: "sum", Avg: "average", Min: "least", Max: "most"}


def group_spec(result: type) -> tuple[type | None, tuple[str, ...], tuple[Measure, ...]]:
    """The model, the group columns and the measures of a `group` result class. The
    model is None when no Sum, Avg, Min or Max names one."""
    hints = typing.get_type_hints(result, include_extras=True)
    model: type | None = None
    by: list[str] = []
    measures: list[Measure] = []
    for found in dataclasses.fields(result):
        marks = [mark for mark in typing.get_args(hints[found.name])[1:] if _is_mark(mark)]
        if not marks:
            by.append(found.name)
            continue
        mark = marks[0]
        if isinstance(mark, CountRows):
            _check_count(result, found.name, hints[found.name])
            measures.append(Measure("count", found.name, None))
            continue
        _check_measure(result, found.name, hints[found.name], mark)
        if model is not None and mark.column.model is not model:
            raise TypeError(
                f"{result.__name__}.{found.name} measures {mark.column!r}, but the other measures are of "
                f"{model.__name__}. One group works on one model."
            )
        model = mark.column.model
        measures.append(Measure(_MEASURES[type(mark)], found.name, mark.column.name))
    if not by and not measures:
        raise TypeError(f"{result.__name__} has no field: a group result names a column, or a number such as CountRows()")
    return model, tuple(by), tuple(measures)


def _check_count(result: type, name: str, hint: object) -> None:
    got, nullable = unwrap_hint(hint)
    if got is not int or nullable:
        raise TypeError(f"{result.__name__}.{name} counts rows, so it is an int (not None): write {name}: int")


def _check_measure(result: type, name: str, hint: object, mark: object) -> None:
    """A measure keeps a kind the database gives: Sum keeps the kind of its column (int, float or
    Decimal or timedelta), Avg is float for int and float and Decimal for Decimal, Min and Max keep the kind.
    A nullable column can give None, so the hint must allow None."""
    column = mark.column  # type: ignore[attr-defined]
    column_hint = typing.get_type_hints(column.model, include_extras=True)[column.name]
    base, column_nullable = unwrap_hint(column_hint)
    if isinstance(mark, Avg):
        if base in (int, float):
            expected: type = float
        elif base is decimal.Decimal:
            expected = decimal.Decimal
        else:
            raise TypeError(f"{result.__name__}.{name}: Avg needs an int, float or Decimal column, not {base!r}")
    elif isinstance(mark, Sum):
        if base not in (int, float, decimal.Decimal, datetime.timedelta):
            raise TypeError(
                f"{result.__name__}.{name}: Sum needs an int, float, Decimal or timedelta column, not {base!r}"
            )
        expected = base
    else:
        expected = base
    got, nullable = unwrap_hint(hint)
    if got is not expected:
        raise TypeError(
            f"{result.__name__}.{name} is {got!r}, but this measure gives {expected.__name__}: write {name}: {expected.__name__}"
        )
    if column_nullable and not nullable:
        raise TypeError(
            f"{result.__name__}.{name} may be None, because {column.model.__name__}.{column.name} can be None: "
            f"write {name}: {expected.__name__} | None"
        )


def _is_mark(mark: object) -> bool:
    return isinstance(mark, CountRows | Sum | Avg | Min | Max)

