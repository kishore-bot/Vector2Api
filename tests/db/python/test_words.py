"""Each word records the step that plan.rs expects. The expected tuples are the
node form of stage3.md: a variant is its name as text, then its fields in order."""

from datetime import date

from helpers import plan_of
from models import ByCustomer, NewTask, Order, Project, Stats, Task, TASK_FIELDS
from vector2.db import add, check, count, desc, find, get, group, now, optional, page, remove, save, change
from vector2.db import Page
from vector2.errors import Conflict


def open_tasks(self, project_id: int) -> list[Task]:
    return find(Task, where=[Task.project_id == project_id, Task.status == "open"], order=Task.id.desc(), limit=20)


def test_find_with_where_order_and_limit() -> None:
    plan, catalog = plan_of(open_tasks)
    assert plan == (
        "open_tasks",
        (
            ("find", 0,
             (("compare", 1, "equal", ("arg", 0, ())), ("compare", 3, "equal", ("const", "open"))),
             ((0, True),), ("const", 20), False),
        ),
        ("rows", 0, TASK_FIELDS),
    )
    assert catalog[0][0][0] == "Task"


def stats(self, id: int, today: date) -> Stats:
    mine = Task.project_id == id
    return Stats(total=count(Task, where=[mine]), late=count(Task, where=[mine, Task.due_on < today]))


def test_count_twice_gives_two_steps_and_an_object_answer() -> None:
    plan, _ = plan_of(stats)
    mine = (("compare", 1, "equal", ("arg", 0, ())),)
    assert plan == (
        "stats",
        (
            ("count", 0, mine),
            ("count", 0, mine + (("compare", 5, "less", ("arg", 1, ())),)),
        ),
        ("object", (("total", ("value", ("counted", 0))), ("late", ("value", ("counted", 1))))),
    )


def create(self, new: NewTask) -> Task:
    project = get(Project, new.project_id, lock=True)
    check(project.archived == False, Conflict("the project is archived"))  # noqa: E712
    return add(Task(project_id=project.id, title=new.title))


def test_get_lock_check_and_add_with_row_fields() -> None:
    plan, _ = plan_of(create)
    assert plan == (
        "create",
        (
            ("get", 0, ("arg", 0, (0,)), True),
            ("check", ("compare", ("row", 0, 1), "equal", ("const", False)),
             ("E_CONFLICT", "the project is archived")),
            ("add", 1,
             ((1, ("row", 0, 0)), (2, ("arg", 0, (1,))), (3, ("const", "open")), (4, ("const", 0)), (5, ("const", None))),
             None),
        ),
        ("rows", 2, TASK_FIELDS),
    )


def list_open(self, status: str | None) -> list[Task]:
    return find(Task, where=[optional(Task.status == status)])


def test_optional_leaves_the_condition_out_when_its_argument_is_none() -> None:
    plan, _ = plan_of(list_open)
    assert plan == (
        "list_open",
        (("find", 0, (("given", ("arg", 0, ()), ("compare", 3, "equal", ("arg", 0, ()))),), (), None, False),),
        ("rows", 0, TASK_FIELDS),
    )


def shift(self, id: int, position: int) -> None:
    change(Task, where=[Task.project_id == id, Task.position > position], position=Task.position - 1)


def test_change_sets_a_column_from_itself() -> None:
    plan, _ = plan_of(shift)
    assert plan == (
        "shift",
        (
            ("change", 0,
             (("compare", 1, "equal", ("arg", 0, ())), ("compare", 4, "greater", ("arg", 1, ()))),
             ((4, ("math", "sub", ("column", 4), ("const", 1))),)),
        ),
        "nothing",
    )


def delete(self, id: int) -> None:
    remove(Task, where=[Task.id == id])


def test_remove_is_one_step() -> None:
    plan, _ = plan_of(delete)
    assert plan == ("delete", (("remove", 0, (("compare", 0, "equal", ("arg", 0, ())),)),), "nothing")


def rename(self, id: int, title: str, version: int) -> None:
    save(Task, id, version=version, title=title)


def test_save_with_the_expected_version() -> None:
    plan, _ = plan_of(rename)
    assert plan == (
        "rename",
        (("save", 0, ("arg", 0, ()), ((2, ("arg", 1, ())),), ("arg", 2, ())),),
        "nothing",
    )


def top(self) -> list[ByCustomer]:
    return group(ByCustomer, where=[Order.paid == True], order=desc("total"), limit=10)  # noqa: E712


def test_group_orders_by_a_measure_name_and_answers_the_names() -> None:
    plan, _ = plan_of(top)
    assert plan == (
        "top",
        (
            ("group", 0,
             (("compare", 2, "equal", ("const", True)),),
             (1,),
             (("count", None), ("sum", 3)),
             ((2, True),),
             ("const", 10)),
        ),
        ("groups", 0, ("customer_id", "orders", "total")),
    )


def feed(self, project: int, after: str | None, size: int) -> Page[Task]:
    return page(Task, where=[Task.project_id == project], order=Task.id.desc(), size=size, cursor=after)


def test_page_takes_size_and_cursor_from_arguments() -> None:
    plan, _ = plan_of(feed)
    assert plan == (
        "feed",
        (("page", 0, (("compare", 1, "equal", ("arg", 0, ())),), ((0, True),), ("arg", 2, ()), ("arg", 1, ())),),
        ("page", 0, TASK_FIELDS),
    )


def stamp(self, id: int) -> Task:
    return add(Task(project_id=id, title="x", created=now()))


def test_now_is_the_time_of_the_request_in_a_row() -> None:
    plan, _ = plan_of(stamp)
    assert plan[1] == (
        ("add", 0,
         ((1, ("arg", 0, ())), (2, ("const", "x")), (3, ("const", "open")), (4, ("const", 0)), (5, ("const", None)), (6, "now")),
         None),
    )


def total_open(self, project: int) -> int:
    return self.open_count(project)


def open_count(self, project: int) -> int:
    return count(Task, where=[Task.project_id == project, Task.status == "open"])


def test_a_call_to_another_db_method_is_inlined_into_the_plan() -> None:
    plan, _ = plan_of(total_open, {"open_count": open_count})
    assert plan == (
        "total_open",
        (("count", 0, (("compare", 1, "equal", ("arg", 0, ())), ("compare", 3, "equal", ("const", "open")))),),
        ("value", ("counted", 0)),
    )


def add_labels(self, task: int, label_ids: list[int]) -> None:
    add([Task(project_id=task, title="x") for n in label_ids])


def test_a_comprehension_over_a_list_argument_is_one_row_pattern() -> None:
    plan, _ = plan_of(add_labels)
    assert plan[1][0][0] == "add"
    assert plan[1][0][3] == ("arg", 1, ())
