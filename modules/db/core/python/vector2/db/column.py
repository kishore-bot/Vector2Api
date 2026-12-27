"""A column of a model: `Task.status`. On the class it is this object; on an
instance the field keeps its own value (a non-data descriptor, so the instance
attribute wins). Comparisons make conditions, arithmetic makes a change value."""

from dataclasses import dataclass
from typing import Any

from vector2.db.conditions import Compare, Text, Within


class Column:
    __slots__ = ("model", "name")

    def __init__(self, model: type, name: str) -> None:
        self.model = model
        self.name = name

    def __get__(self, instance: object | None, owner: type | None = None) -> "Column":
        return self

    def __repr__(self) -> str:
        return f"{self.model.__name__}.{self.name}"

    # Same identity for every use: a column is a key of nothing, but a hash must not be a comparison.
    __hash__ = object.__hash__

    def __eq__(self, other: object) -> Compare:  # type: ignore[override]
        return Compare(self, "equal", other)

    def __ne__(self, other: object) -> Compare:  # type: ignore[override]
        return Compare(self, "not_equal", other)

    def __lt__(self, other: Any) -> Compare:
        return Compare(self, "less", other)

    def __le__(self, other: Any) -> Compare:
        return Compare(self, "less_equal", other)

    def __gt__(self, other: Any) -> Compare:
        return Compare(self, "greater", other)

    def __ge__(self, other: Any) -> Compare:
        return Compare(self, "greater_equal", other)

    def in_(self, values: Any) -> Within:
        """One of a list, or of a `find(Model.column, ...)` (one statement, no extra trip)."""
        return Within(self, values)

    def contains(self, text: Any, *, case: bool = True) -> Text:
        """The column holds `text`. `case=False` searches without case."""
        return Text(_cased("contains", case), self, text)

    def starts_with(self, text: Any, *, case: bool = True) -> Text:
        return Text(_cased("starts_with", case), self, text)

    def search(self, text: Any) -> Text:
        """Words of a text column that is `Searchable()`."""
        return Text("search", self, text)

    def desc(self) -> "Sort":
        return Sort(self, None, True)

    def asc(self) -> "Sort":
        return Sort(self, None, False)

    def __add__(self, other: Any) -> "Arith":
        return Arith(self, "add", other)

    def __sub__(self, other: Any) -> "Arith":
        return Arith(self, "sub", other)

    def __mul__(self, other: Any) -> "Arith":
        return Arith(self, "mul", other)


@dataclass(frozen=True, slots=True, eq=False)
class Arith:
    """`Task.position - 1`: a column with a plus, minus or times. Only in `change`."""

    column: Column
    op: str
    value: Any


@dataclass(frozen=True, slots=True, eq=False)
class Sort:
    """An order: a column (`Task.id.desc()`) or a name of a result field (`desc("total")`)."""

    column: Column | None
    name: str | None
    down: bool


def _cased(kind: str, case: object) -> str:
    """The kind of the condition: a plan is made once, so `case` is a fixed value."""
    if not isinstance(case, bool):
        raise TypeError(f"{kind}(case=...) is True or False, written in the plan, not a value of the request")
    return kind if case else f"{kind}_nocase"
