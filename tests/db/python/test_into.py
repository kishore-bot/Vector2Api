"""`into=View`: only the fields of the view are read; `page(into=TaskPage)`."""

from dataclasses import dataclass
from datetime import date
from typing import Annotated

import pytest
from helpers import plan_of
from models import Project, Task
from vector2.db import Children, Count as Total, Model, Ref, Through, build, find, get, key, load, optional, page, trace


@dataclass
class TaskView:
    id: int
    title: str


@dataclass
class TaskPage:
    tasks: list[TaskView]
    cursor: str | None


def views(self) -> list[TaskView]:
    return find(Task, into=TaskView)


def one(self, id: int) -> TaskView:
    return get(Task, id, into=TaskView)


def paged(self, after: str | None = None) -> TaskPage:
    return page(Task, size=10, cursor=after, into=TaskPage)


def test_only_the_columns_of_the_view_are_in_the_answer() -> None:
    for function in (views, one):
        plan, catalog = plan_of(function)
        names = [name for name, _ in plan[2][2]]
        assert names == ["id", "title"]


def test_a_page_class_keeps_its_own_names() -> None:
    plan, _ = plan_of(paged)
    assert plan[2][0] == "page_as"
    assert [name for name, _ in plan[2][2]] == ["id", "title"]
    assert plan[2][3:] == ("tasks", "cursor")


@dataclass
class Wrong:
    nothing: int


@dataclass
class WrongType:
    title: int


def unknown(self) -> list[Wrong]:
    return find(Task, into=Wrong)


def mistyped(self) -> list[WrongType]:
    return find(Task, into=WrongType)


def test_a_wrong_view_is_refused_with_what_to_change() -> None:
    with pytest.raises(Exception, match="has no column nothing"):
        plan_of(unknown)
    with pytest.raises(Exception, match="give both the same type"):
        plan_of(mistyped)


def either(self, q: str | None = None) -> list[Task]:
    return find(Task, where=[optional(Task.title.contains(q) | Task.status.contains(q))])


def around_find(self, pid: int | None = None) -> list[Task]:
    return find(Task, where=[optional(Task.project_id.in_(find(Project.id, where=[Project.id == pid])))])


def half(self, q: str | None = None) -> list[Task]:
    return find(Task, where=[optional(Task.title.contains(q) | (Task.status == "open"))])


def test_optional_takes_an_or_and_an_in_find_with_one_argument() -> None:
    for function in (either, around_find):
        plan, _ = plan_of(function)
        (where,) = plan[1][0][2]
        assert where[0] == "given" and where[1] == ("arg", 0, ())


def test_optional_needs_the_argument_on_every_side_of_an_or() -> None:
    with pytest.raises(Exception, match="each side needs the argument"):
        plan_of(half)


class Comment(Model, tenant=True):
    id: int = key()
    task_id: Annotated[int, Ref(Task)]
    text: str
    tenant_id: str


class Tag(Model, tenant=True):
    id: int = key()
    name: str
    tenant_id: str


class TaskTag(Model, tenant=True):
    id: int = key()
    task_id: Annotated[int, Ref(Task)]
    tag_id: Annotated[int, Ref(Tag)]
    tenant_id: str


@dataclass
class TagView:
    name: str


@dataclass
class TaskFull:
    id: int
    title: str
    due_on: date | None
    notes: Annotated[list[str], Children(Comment.task_id, only=Comment.text, limit=5)]
    tags: Annotated[list[TagView], Through(TaskTag.task_id, TaskTag.tag_id, by=Tag.name)]
    comments: Annotated[int, Total(Comment.task_id)]


def full(self, id: int) -> TaskFull:
    return load(TaskFull, id)


def test_load_is_one_get_then_one_read_for_each_relation() -> None:
    plan, _ = plan_of(full)
    name, steps, answer = plan
    assert [step[0] for step in steps] == ["get", "find", "find", "count"]
    assert steps[1][4] == ("const", 5) and steps[2][4] is None
    assert steps[2][2][0][0] == "in_rows"
    assert answer[0] == "object"
    assert [part[0] for part, in zip(answer[1])] == ["id", "title", "due_on", "notes", "tags", "comments"]
    assert answer[1][3][1][0] == "column" and answer[1][4][1][0] == "rows"


@dataclass
class NoRelation:
    id: int


@dataclass
class BadBy:
    id: int
    tags: Annotated[list[TagView], Through(TaskTag.task_id, TaskTag.tag_id, by=TaskTag.id)]


@dataclass
class BadCount:
    comments: Annotated[str, Total(Comment.task_id)]


def no_relation(self, id: int) -> NoRelation:
    return load(NoRelation, id)


def bad_by(self, id: int) -> BadBy:
    return load(BadBy, id)


def bad_count(self, id: int) -> BadCount:
    return load(BadCount, id)


def test_a_wrong_load_view_says_what_to_change() -> None:
    for function, text in ((no_relation, "use get"), (bad_by, "takes a column of Tag"), (bad_count, "it is an int")):
        with pytest.raises(Exception, match=text):
            plan_of(function)


def test_the_answer_builds_the_view() -> None:
    plan = trace.trace(full, {})
    cells = [1, "a", None, ["x"], [["red"]], 2]
    made = build.maker(plan.answer, TaskFull).make(cells)
    assert made == TaskFull(1, "a", None, ["x"], [TagView("red")], 2)
