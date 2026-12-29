"""Plan values: where a number, a text or a row comes from. The field names are
the Python side of the nodes in `modules/db/core/src/plan.rs`. `encode.py` turns
them into the tuples that the Rust runner reads."""

from dataclasses import dataclass


@dataclass(frozen=True, slots=True, eq=False)
class Const:
    """A value that is the same at every request: a number, text, date or None,
    or a constant list (a tuple)."""

    value: object


@dataclass(frozen=True, slots=True, eq=False)
class Arg:
    """An argument of the function (`index` in the signature, after self), or a
    field of it. `path` holds the field positions in the dataclass."""

    index: int
    path: tuple[int, ...] = ()


@dataclass(frozen=True, slots=True, eq=False)
class Row:
    """One field of the row that an earlier step gave."""

    step: int
    model: type
    name: str


@dataclass(frozen=True, slots=True, eq=False)
class Counted:
    """The number that an earlier `count` gave."""

    step: int


@dataclass(frozen=True, slots=True, eq=False)
class Now:
    """The time of the request, the same in every step."""


@dataclass(frozen=True, slots=True, eq=False)
class CallerValue:
    """A value of the caller in a row rule: "user", "tenant" or "permissions"."""

    part: str


@dataclass(frozen=True, slots=True, eq=False)
class Item:
    """The item of the list that `add([...])` loops over. `path` as in `Arg`."""

    path: tuple[int, ...] = ()


@dataclass(frozen=True, slots=True, eq=False)
class ColumnOf:
    """A column of the row that a `change` changes: `position=Task.position - 1`."""

    model: type
    name: str


@dataclass(frozen=True, slots=True, eq=False)
class Math:
    """Plus, minus or times. `op` is "add", "sub" or "mul"."""

    op: str
    left: "Value"
    right: "Value"


@dataclass(frozen=True, slots=True, eq=False)
class Made:
    """The default of `now()` or `version()` on a model field. It is not a plan
    value: it turns into `Now` when a word uses it inside a plan."""

    by: str


type Value = Const | Arg | Row | Counted | Now | Item | ColumnOf | Math | CallerValue
