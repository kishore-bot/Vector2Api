"""The objects of an answer, for each kind of answer (`build.maker`)."""

import datetime
import decimal
import enum
import uuid
from dataclasses import dataclass, field
from typing import Annotated

import pytest

from vector2 import _engine
from vector2.db import build, cells, results, steps

UTC = datetime.UTC


class Color(enum.Enum):
    RED = "red"


@dataclass(frozen=True, slots=True)
class Tag:
    name: str
    at: datetime.datetime | None = None


@dataclass
class Task:
    id: int
    price: decimal.Decimal
    day: datetime.date | None
    key: uuid.UUID
    color: Color
    tags: list[Tag] = field(default_factory=list)
    marks: list[str] = field(default_factory=list)
    seen: int = field(default=0, init=False)

    def __post_init__(self) -> None:
        self.seen = self.id * 2


@dataclass(frozen=True, slots=True, kw_only=True)
class View:
    id: int
    note: str | None = "default"


@dataclass
class Tree:
    name: str
    below: "list[Tree]"


@dataclass(frozen=True)
class Both:
    count: int
    first: View
    every: list[View]
    ids: list[int]


KEY = uuid.UUID(int=5)
NAMES = ("id", "price", "day", "key", "color", "tags", "marks")
ROW = [1, "1.50", "2026-12-28", str(KEY), "red", [["a", ["time", 1_000_000]], ["b", None]], ["x"]]
TASK = Task(
    1, decimal.Decimal("1.50"), datetime.date(2026, 12, 28), KEY, Color.RED,
    [Tag("a", datetime.datetime(1970, 1, 1, 0, 0, 1, tzinfo=UTC)), Tag("b")], ["x"],
)


def make(answer: steps.Answer, cell: object, hint: object = None) -> object:
    return build.maker(answer, hint).make(cell)


def test_scalars() -> None:
    value = steps.Scalar(None)
    moment = make(value, ("time", -1), datetime.datetime | None)
    assert moment == datetime.datetime(1969, 12, 31, 23, 59, 59, 999999, tzinfo=UTC)
    assert moment.tzinfo is UTC
    assert make(value, "2026-01-02", datetime.date) == datetime.date(2026, 1, 2)
    assert make(value, "2.00", Annotated[decimal.Decimal, "mark"]) == decimal.Decimal("2.00")
    assert make(value, str(KEY), uuid.UUID) == KEY
    assert make(value, "red", Color) is Color.RED
    assert make(value, None, Color | None) is None
    assert make(value, 7, int) == 7
    assert make(value, [["time", 5], None], list[str]) == [["time", 5], None]
    assert make(value, ["red", None], list[Color]) == [Color.RED, None]
    assert make(value, None, list[int]) is None
    assert make(value, ["a", None], Tag) == Tag("a")
    assert make(value, None, Tag | None) is None
    assert make(steps.Column(0, Tag, "name"), ["a"], list[str]) == ["a"]
    assert make(steps.Nothing(), 3, None) is None


def test_rows_run_post_init_and_keep_their_class() -> None:
    one = steps.Rows(0, Task, NAMES, True)
    made = make(one, ROW, Task)
    assert made == TASK and made.seen == 2 and type(made.tags) is list
    assert make(steps.Rows(0, Task, NAMES, False), [ROW, ROW], list[Task]) == [TASK, TASK]
    assert make(steps.Rows(0, Task, NAMES, False), [], list[Task]) == []
    into = steps.Rows(0, Task, ("id", "note"), False, View)
    assert make(into, [[1, None], [2, "n"]], list[View]) == [View(id=1, note=None), View(id=2, note="n")]


def test_pages() -> None:
    paged = steps.Paged(0, View, ("id", "note"))
    made = make(paged, [[[1, "a"]], "next"], results.Page[View])
    assert made == results.Page(items=[View(id=1, note="a")], next="next")
    assert make(paged, [[], None], results.Page[View]) == results.Page(items=[], next=None)


def test_groups_objects_and_fixed_lists() -> None:
    grouped = steps.Grouped(0, ("id", "note"))
    assert make(grouped, [[1, "a"]], list[View]) == [View(id=1, note="a")]
    both = steps.Object(
        Both,
        (
            ("count", steps.Scalar(None)),
            ("first", steps.Rows(0, View, ("id", "note"), True)),
            ("every", steps.Rows(1, View, ("id", "note"), False)),
            ("ids", steps.Column(1, View, "id")),
        ),
    )
    made = make(both, [2, [1, "a"], [[2, "b"]], [2]], Both)
    assert made == Both(2, View(id=1, note="a"), [View(id=2, note="b")], [2])
    fixed = steps.ListOf((steps.Scalar(None), steps.Scalar(None)))
    assert make(fixed, ["1.0", "2.0"], list[decimal.Decimal]) == [decimal.Decimal("1.0"), decimal.Decimal("2.0")]


def test_a_class_that_holds_itself() -> None:
    made = make(steps.Scalar(None), ["a", [["b", [["c", []]]]]], Tree)
    assert made == Tree("a", [Tree("b", [Tree("c", [])])])


def test_a_wrong_answer_is_refused() -> None:
    one = steps.Rows(0, View, ("id", "note"), True)
    with pytest.raises(ValueError):
        make(one, [1], View)
    with pytest.raises(TypeError):
        make(one, "no list", View)
    with pytest.raises(decimal.InvalidOperation):
        make(steps.Scalar(None), "no", decimal.Decimal)
    with pytest.raises(ValueError):
        make(steps.ListOf((steps.Scalar(None),)), [1, 2], list[int])


def test_handed_values_are_those_of_python() -> None:
    values = [None, "a", True, 1.5, b"x", 7, Color.RED, Tag("a"), [1, ["b"]], datetime.date(2026, 1, 2), KEY]
    assert _engine.handed(values, cells.argument) == tuple(map(cells.argument, values))
    with pytest.raises(TypeError):
        _engine.handed([2**63], cells.argument)
