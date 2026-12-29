"""Every trap of traps.md is refused at startup, with its file, line, reason, the
fix and the rule. Each function below is one trap; it must not be accepted."""

from dataclasses import field
from datetime import UTC, datetime
from decimal import Decimal
from uuid import uuid4

import pytest
from helpers import refused
from models import Project, Task
from vector2.db import Model, add, check, find, get, key
from vector2.errors import Conflict, StartupError

LIMITS = [10]  # a mutable value of the module: a plan would keep the old one


def helper(value: int) -> int:
    return value


def if_on_value(self, status: str) -> list[Task]:
    if status == "done":
        return find(Task)
    return find(Task)


def is_on_value(self, status: str | None) -> list[Task]:
    flag = status is None
    return find(Task)


def and_on_values(self, status: str) -> list[Task]:
    return find(Task, where=[Task.status == status and Task.id == 1])


def in_on_list(self, ids: list[int]) -> bool:
    flag = 3 in ids
    return flag


def len_of_list(self, ids: list[int]) -> int:
    return len(ids)


def fstring_of_argument(self, name: str) -> str:
    title = f"x {name}"
    return title


def clock_per_request(self) -> Task:
    stamp = datetime.now(UTC)
    return get(Task, 1)


def random_key(self) -> Task:
    value = uuid4()
    return get(Task, 1)


def read_self_field(self, limit: int) -> list[Task]:
    return find(Task, limit=self.limit)


def try_block(self, id: int) -> Task:
    try:
        return get(Task, id)
    except KeyError:
        return get(Task, 1)


def loop_over_list(self, ids: list[int]) -> list[Task]:
    for n in ids:
        find(Task)
    return find(Task)


def module_list_in_plan(self, id: int) -> list[Task]:
    return find(Task, where=[Task.position < LIMITS])


def plain_helper_call(self, id: int) -> list[Task]:
    return find(Task, where=[Task.id == helper(id)])


def print_in_plan(self, id: int) -> Task:
    print(id)
    return get(Task, id)


def division_in_plan(self, id: int) -> Task:
    half = id / 2
    return get(Task, half)


def chained_comparison(self, low: int, high: int) -> list[Task]:
    return find(Task, where=[Task.position < low < Task.position])


def int_of_argument(self, total: Decimal) -> int:
    return int(total)


def is_none_on_column_in_plan(self, id: int) -> list[Task]:
    return find(Task, where=[Task.due_on == None])  # noqa: E711 (allowed: IS NULL)


def other_models_column(self, id: int) -> list[Task]:
    return find(Task, where=[Project.archived == False])  # noqa: E712


def row_compared_as_whole(self, id: int) -> None:
    project = get(Project, id)
    check(project == 3, Conflict("x"))


def tenant_set_by_request(self, title: str) -> Task:
    return add(Task(tenant_id="other", project_id=1, title=title))


def check_with_text_of_request(self, id: int) -> None:
    check(id == 1, Conflict(id))


def check_compares_a_column(self, id: int) -> None:
    check(Task.id == id, Conflict("x"))



@pytest.mark.parametrize(
    ("function", "rule"),
    [
        (if_on_value, "plan-if"),
        (is_on_value, "plan-is"),
        (and_on_values, "plan-bool"),
        (in_on_list, "plan-in"),
        (len_of_list, "plan-call"),
        (fstring_of_argument, "plan-format"),
        (clock_per_request, "plan-clock"),
        (random_key, "plan-random"),
        (read_self_field, "plan-self"),
        (try_block, "plan-try"),
        (loop_over_list, "plan-loop"),
        (module_list_in_plan, "plan-global"),
        (plain_helper_call, "plan-call"),
        (print_in_plan, "plan-call"),
        (division_in_plan, "plan-div"),
        (chained_comparison, "plan-bool"),
        (int_of_argument, "plan-call"),
        (row_compared_as_whole, "plan-compare"),
        (check_with_text_of_request, "plan-trace"),
        (check_compares_a_column, "plan-trace"),
    ],
)
def test_each_trap_is_refused_with_its_rule(function, rule) -> None:
    text = refused(function)
    assert f"Rule: {rule}" in text, text
    assert "test_traps.py" in text  # the place is this file, with its line


def test_a_condition_of_another_model_is_refused_by_name() -> None:
    assert "belongs to Project" in refused(other_models_column)


def test_a_request_value_cannot_set_the_tenant() -> None:
    assert "the server supplies the tenant" in refused(tenant_set_by_request)


def test_a_message_of_check_must_be_constant() -> None:
    assert "constant text" in refused(check_with_text_of_request)


def test_a_check_compares_values_not_columns() -> None:
    assert "compares a column" in refused(check_compares_a_column)


def test_is_none_on_a_column_is_allowed_and_means_is_null() -> None:
    from helpers import plan_of

    plan, _ = plan_of(is_none_on_column_in_plan)
    assert plan[1] == (("find", 0, (("compare", 5, "equal", ("const", None)),), (), None, False),)


def test_a_model_with_a_default_factory_is_refused_at_class_creation() -> None:
    with pytest.raises(StartupError, match="default_factory"):

        class Bad(Model):
            id: int = key()
            tags: list[str] = field(default_factory=list)
