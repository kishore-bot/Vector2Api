"""What used to be dropped or ignored in silence is a startup error now: the place, the
reason and what to write instead. Also the group types (P1). Traced, not run."""

from dataclasses import dataclass
from typing import Annotated

import pytest
from helpers import refused
from models import Project, Task
from vector2.db import CountRows, Model, Sum, add, check, find, get, group, key
from vector2.db.schema import spec_of
from vector2.errors import Conflict, StartupError


class Line(Model):
    id: int = key()
    amount: int | None = None


@dataclass(frozen=True, slots=True)
class LineTotals:
    amount: Annotated[int, Sum(Line.amount)]


@dataclass(frozen=True, slots=True)
class BadCount:
    orders: Annotated[str, CountRows()]


@dataclass(frozen=True, slots=True)
class Point:
    x: int


_BAD_IDS = [1, 2]


def returns_condition(self, id: int) -> bool:
    return Task.id == id


def bare_order(self) -> list[Task]:
    return find(Task, order=Task.id)


def column_limit_in_sub_find(self) -> list[Task]:
    return find(Task, where=[Task.project_id.in_(find(Project.id, where=[Project.archived == False], limit=5))])


def no_annotation(self, id: int):
    return get(Task, id)


def wrong_annotation(self, id: int) -> Project:
    return get(Task, id)


def bad_count(self) -> list[BadCount]:
    return group(BadCount)


def nullable_sum(self) -> list[LineTotals]:
    return group(LineTotals)


def list_of_module(self) -> list[Task]:
    return find(Task, where=[Task.id.in_(_BAD_IDS)])


def branch(self, id: int) -> bool:
    if id:
        return True
    return False


def empty_message(self, id: int) -> bool:
    check(id == 1, Conflict(""))
    return True


def test_a_condition_is_not_a_result() -> None:
    assert "a condition or a column" in refused(returns_condition)


def test_a_bare_column_in_order_is_refused() -> None:
    assert ".asc() or .desc()" in refused(bare_order)


def test_find_of_a_column_refuses_limit() -> None:
    assert "takes only where" in refused(column_limit_in_sub_find)


def test_a_missing_return_annotation_is_refused() -> None:
    assert "needs a return annotation" in refused(no_annotation)


def test_a_return_annotation_that_does_not_match_is_refused() -> None:
    assert "is annotated Project" in refused(wrong_annotation)


def test_a_count_must_be_an_int() -> None:
    assert "counts rows" in refused(bad_count)


def test_a_sum_of_a_nullable_column_needs_none_in_the_hint() -> None:
    assert "may be None" in refused(nullable_sum)


def test_a_list_of_the_module_is_refused() -> None:
    assert "is a list of the module" in refused(list_of_module)


def test_a_branch_gets_the_branch_hint() -> None:
    assert "async def" in refused(branch)


def test_an_empty_error_message_is_refused() -> None:
    assert "cannot be empty" in refused(empty_message)


def test_a_dict_field_is_refused() -> None:
    class Bag(Model):
        id: int = key()
        data: dict[str, int]

    with pytest.raises(StartupError, match="is a dict"):
        spec_of(Bag)


def test_a_dataclass_field_is_refused() -> None:
    class Shape(Model):
        id: int = key()
        corner: Point

    with pytest.raises(StartupError, match="is the dataclass Point"):
        spec_of(Shape)


def empty_line(self) -> Line:
    return add(Line(amount=None))


def test_add_sends_an_explicit_none_as_a_constant() -> None:
    from helpers import plan_of

    plan, _ = plan_of(empty_line)
    assert plan[1][0][0] == "add"
    assert plan[1][0][2] == ((plan[1][0][2][0][0], ("const", None)),)
