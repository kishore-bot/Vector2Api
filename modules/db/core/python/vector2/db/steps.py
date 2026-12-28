"""The plan of an `@db` function as Python objects, in the order of `plan.rs`.
Each class keeps the field order of its Rust struct or variant, so `encode.py`
can write the tuples in that order. Models are classes here; ids come at encode."""

from dataclasses import dataclass

from vector2.db.values import Value


# Conditions of `where=`: a column of a model against a plan value.
@dataclass(frozen=True, slots=True, eq=False)
class Compare:
    model: type
    name: str
    sign: str
    value: Value


@dataclass(frozen=True, slots=True, eq=False)
class Within:
    """The column is one of the values of a list."""

    model: type
    name: str
    values: Value


@dataclass(frozen=True, slots=True, eq=False)
class InRows:
    """The column is one of the values of a column of rows of another model, in the same statement."""

    model: type
    name: str
    sub_model: type
    take: str
    wheres: tuple["Cond", ...]


@dataclass(frozen=True, slots=True, eq=False)
class Text:
    """`contains`, `starts_with` or `search`; `kind` is that word."""

    kind: str
    model: type
    name: str
    value: Value


@dataclass(frozen=True, slots=True, eq=False)
class All:
    parts: tuple["Cond", ...]


@dataclass(frozen=True, slots=True, eq=False)
class AnyOf:
    parts: tuple["Cond", ...]


@dataclass(frozen=True, slots=True, eq=False)
class Not:
    part: "Cond"


@dataclass(frozen=True, slots=True, eq=False)
class Given:
    """Left out when its argument is None: `optional(...)`."""

    part: "Cond"
    arg: Value


type Cond = Compare | Within | InRows | Text | All | AnyOf | Not | Given


# Conditions of `check`: plan values compared with each other.
@dataclass(frozen=True, slots=True, eq=False)
class Holds:
    left: Value
    sign: str
    right: Value


type Test = Holds | All | AnyOf | Not


@dataclass(frozen=True, slots=True, eq=False)
class Order:
    name: str
    down: bool


@dataclass(frozen=True, slots=True, eq=False)
class Refusal:
    """The error of a `check`: its code (the class's `code`) and its text."""

    code: str
    message: str


@dataclass(frozen=True, slots=True, eq=False)
class Measure:
    """One number of `group`. `kind` is as `Sum` in plan.rs; `name` is the field
    of the result class it fills."""

    kind: str
    name: str
    column: str | None


@dataclass(frozen=True, slots=True, eq=False)
class Get:
    model: type
    key: Value
    lock: bool


@dataclass(frozen=True, slots=True, eq=False)
class Find:
    model: type
    wheres: tuple[Cond, ...]
    order: tuple[Order, ...]
    limit: Value | None
    lock: bool


@dataclass(frozen=True, slots=True, eq=False)
class Count:
    model: type
    wheres: tuple[Cond, ...]


@dataclass(frozen=True, slots=True, eq=False)
class Add:
    model: type
    sets: tuple[tuple[str, Value], ...]
    each: Value | None


@dataclass(frozen=True, slots=True, eq=False)
class Change:
    model: type
    wheres: tuple[Cond, ...]
    sets: tuple[tuple[str, Value], ...]


@dataclass(frozen=True, slots=True, eq=False)
class Put:
    """Adds the row, or leaves the one with the same values in `on` as it is."""

    model: type
    sets: tuple[tuple[str, Value], ...]
    on: tuple[str, ...]


@dataclass(frozen=True, slots=True, eq=False)
class Remove:
    model: type
    wheres: tuple[Cond, ...]


@dataclass(frozen=True, slots=True, eq=False)
class Save:
    model: type
    key: Value
    sets: tuple[tuple[str, Value], ...]
    version: Value | None


@dataclass(frozen=True, slots=True, eq=False)
class SetMany:
    """Different values for many rows: `key` and `sets` are items of the list `each`."""

    model: type
    each: Value
    key: Value
    sets: tuple[tuple[str, Value], ...]


@dataclass(frozen=True, slots=True, eq=False)
class Check:
    test: Test
    refusal: Refusal


@dataclass(frozen=True, slots=True, eq=False)
class Group:
    model: type
    wheres: tuple[Cond, ...]
    by: tuple[str, ...]
    measures: tuple[Measure, ...]
    order: tuple[tuple[int, bool], ...]
    limit: Value | None


@dataclass(frozen=True, slots=True, eq=False)
class Page:
    model: type
    wheres: tuple[Cond, ...]
    order: tuple[Order, ...]
    size: Value
    cursor: Value


type Step = Get | Find | Count | Add | Change | Put | Remove | Save | SetMany | Check | Group | Page


# What the function returns. A step's rows answer with the fields named here.
@dataclass(frozen=True, slots=True, eq=False)
class Nothing:
    pass


@dataclass(frozen=True, slots=True, eq=False)
class Scalar:
    value: Value


@dataclass(frozen=True, slots=True, eq=False)
class Rows:
    """One row (`single`) or a list of rows of the step."""

    step: int
    model: type
    fields: tuple[str, ...]
    single: bool
    # `into=View`: the class that is made instead of the model.
    into: type | None = None


@dataclass(frozen=True, slots=True, eq=False)
class Paged:
    step: int
    model: type
    fields: tuple[str, ...]
    # `page(into=TaskPage)`: an `into.PageInto`.
    into: object = None


@dataclass(frozen=True, slots=True, eq=False)
class Grouped:
    step: int
    names: tuple[str, ...]


@dataclass(frozen=True, slots=True, eq=False)
class Column:
    """One field of the rows of a step, without a name: a value of the row of a
    `get`, or the list of the values of a `find`. The parts of `load`."""

    step: int
    model: type
    name: str


@dataclass(frozen=True, slots=True, eq=False)
class Object:
    """A result class made of answers: one part per field, in field order."""

    cls: type
    parts: tuple[tuple[str, "Answer"], ...]


@dataclass(frozen=True, slots=True, eq=False)
class ListOf:
    """Made objects written out one by one: a list of a fixed length."""

    items: tuple["Answer", ...]


type Answer = Nothing | Scalar | Rows | Paged | Grouped | Column | Object | ListOf


@dataclass(frozen=True, slots=True, eq=False)
class ArgSpec:
    name: str
    hint: object


@dataclass(frozen=True, slots=True, eq=False)
class Plan:
    name: str
    args: tuple[ArgSpec, ...]
    steps: tuple[Step, ...]
    answer: Answer
    writes: bool
