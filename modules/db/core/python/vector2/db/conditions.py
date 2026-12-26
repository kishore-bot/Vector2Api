"""What `Task.status == status` and `a & b` make while an `@db` function is traced.
These hold the Python values as the user wrote them. `lower.py` turns them into
plan conditions (`steps.py`) and checks that each column belongs to the model."""

from dataclasses import dataclass
from typing import Any

from vector2.db.recorder import TraceError


class Condition:
    """Base of every condition. A condition has no truth value: `and`, `or`, `not`,
    `if` and chained comparisons all ask for one, and that is refused. Use `&`, `|`, `~`."""

    __slots__ = ()

    def __bool__(self) -> bool:
        raise TraceError(
            "plan-bool",
            "a condition has no truth value. Use & for and, | for or, ~ for not, and where=[...] for a filter",
        )

    def __and__(self, other: "Condition") -> "Both":
        return Both("and", self, other)

    def __or__(self, other: "Condition") -> "Both":
        return Both("or", self, other)

    def __invert__(self) -> "Negate":
        return Negate(self)


@dataclass(frozen=True, slots=True, eq=False)
class Compare(Condition):
    """A column against a value. `sign` is "equal", "not_equal", "less", "less_equal",
    "greater" or "greater_equal"."""

    column: Any
    sign: str
    value: Any


@dataclass(frozen=True, slots=True, eq=False)
class Within(Condition):
    """A column is one of `values`: a list, or the `find(Column)` of another model."""

    column: Any
    values: Any


@dataclass(frozen=True, slots=True, eq=False)
class Text(Condition):
    """`contains`, `starts_with` or `search` of a text column."""

    kind: str
    column: Any
    value: Any


@dataclass(frozen=True, slots=True, eq=False)
class Both(Condition):
    op: str
    left: Condition
    right: Condition


@dataclass(frozen=True, slots=True, eq=False)
class Negate(Condition):
    part: Condition


@dataclass(frozen=True, slots=True, eq=False)
class Optional(Condition):
    """`optional(cond)`: left out when the one argument of `cond` is None."""

    part: Condition


@dataclass(frozen=True, slots=True, eq=False)
class Holds(Condition):
    """Two plan values compared, for `check(...)`: `project.archived == False`."""

    left: Any
    sign: str
    right: Any


@dataclass(frozen=True, slots=True, eq=False)
class SubFind:
    """`find(Model.column, where=...)`: a list of one column, used by `in_` in the
    same statement. It is not a step; it must be used by `in_`."""

    model: type
    name: str
    wheres: tuple[Any, ...]
