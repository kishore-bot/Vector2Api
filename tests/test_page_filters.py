"""Filters of a page with a name: `.filter(before=Task.due < Given)`."""

from datetime import date
from typing import Annotated

import pytest

from vector2 import App, Caller, Db, Deleted, Given, MaxLen, Model, Range, Ref, StartupError, Through, key, query, unit, unscoped
from vector2.api.explain import explain
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data.page import plan_page

TOKENS = {"blue": Caller("blue"), "green": Caller("green")}


class FilterTask(Model, tenant=True):
    id: int = key()
    tenant_id: str
    title: Annotated[str, MaxLen(200)]
    notes: str = ""
    priority: Annotated[int, Range(1, 4)] = 3
    due: date | None = None
    tags: list[str] | None = None


class FilterLabel(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class FilterLink(Model, tenant=True):
    id: int = key()
    tenant_id: str
    task_id: Annotated[int, Ref(FilterTask, on_delete="cascade")]
    label_id: Annotated[int, Ref(FilterLabel, on_delete="cascade")]
    gone: Deleted = None


class FilterOpen(Model):
    id: int = key()
    name: str


class FilterOpenLink(Model, tenant=True):
    id: int = key()
    tenant_id: str
    open_id: Annotated[int, Ref(FilterOpen)]
    label_id: Annotated[int, Ref(FilterLabel)]


@unit
class Tasks:
    db: Db

    listed = query(FilterTask, path="/").newest().page(2, most=100).filter(
        FilterTask.priority,
        before=FilterTask.due < Given,
        late=(FilterTask.due == None) | ~(FilterTask.due >= Given),  # noqa: E711
        q=FilterTask.title.icontains(Given) | FilterTask.notes.icontains(Given),
        starts=FilterTask.title.starts_with(Given),
        label=Through(FilterLink.task_id, FilterLink.label_id),
    ).only(FilterTask.id)


def test_the_statements() -> None:
    plan = plan_page(Tasks.listed, "here", False)
    assert (plan.filters, len(plan.statements)) == (6, 128)
    head, tail = 'SELECT "id" FROM "filter_tasks" WHERE "tenant_id" = $1', 'ORDER BY "id" DESC LIMIT'
    assert plan.statements[0] == f"{head} {tail} $2"
    assert plan.statements[0b10] == f'{head} AND "due" < $2 {tail} $3'
    assert plan.statements[0b100001] == (
        f'{head} AND "priority" = $2 AND "id" IN (SELECT "task_id" FROM "filter_links" '
        f'WHERE "label_id" = $3 AND "tenant_id" = $1 AND "gone" IS NULL) {tail} $4'
    )


@pytest.mark.parametrize(("named", "message"), [
    ({"x": FilterTask.priority == 1}, "a fixed value belongs in"),
    ({"x": (FilterTask.priority == 1) & (FilterTask.due < Given)}, "a fixed value belongs in"),
    ({"x": FilterTask.tenant_id == Caller.tenant}, "a fixed value belongs in"),
    ({"x": FilterTask.due == None}, "has no Given"),  # noqa: E711
    ({"x": (FilterTask.due < Given) | (FilterTask.priority == Given)}, "One value must suit them all"),
    ({"x": FilterTask.tags == Given}, "stored as JSON"),
    ({"x": FilterTask.id.in_([1])}, "cannot use in_"),
    ({"x": 5}, "is a condition with Given"),
    ({"limit": FilterTask.due < Given}, "cannot be called limit"),
    ({"priority": FilterTask.due < Given}, "a filter twice"),
    ({"x": Through(FilterLink.label_id, FilterLink.task_id)}, "does not point at FilterTask"),
    ({"x": Through(FilterLink.task_id, FilterLink.task_id)}, "two fields of one link model"),
    ({f"x{i}": FilterTask.due < Given for i in range(8)}, "more than 8 filters"),
])
def test_wrong_filters(named, message) -> None:
    with pytest.raises(StartupError, match=message):
        plan_page(query(FilterTask).filter(FilterTask.priority, **named).page(5), "Tasks.x", False)


def test_a_tenant_link_needs_a_tenant_page() -> None:
    page = query(FilterOpen).filter(x=Through(FilterOpenLink.open_id, FilterOpenLink.label_id)).page(5)
    with pytest.raises(StartupError, match="FilterOpenLink belongs to a tenant, but FilterOpen does not"):
        plan_page(page, "Open.x", False)
    with pytest.raises(StartupError, match="Given works only in"):
        plan_page(query(FilterOpen).where(FilterOpen.name == Given).page(5), "Open.x", False)


async def test_filters_over_http3(database, tls) -> None:
    config = {"database": database}
    async with open_db(Config(config).database) as db:
        await db.create_tables(FilterTask, FilterLabel, FilterLink)
        with unscoped():
            for tenant in ("blue", "green"):
                labels = [await db.add(FilterLabel(tenant_id=tenant, name=name)) for name in "ab"]
                for i, (title, notes) in enumerate((("50% off", ""), ("Plain", "a_b"), ("x\\y", "OFF"), ("5000", "axb"))):
                    task = await db.add(FilterTask(tenant_id=tenant, title=title, notes=notes, priority=1 + i % 2,
                                                   due=date(2027, 1, 1 + i) if i else None))
                    link = await db.add(FilterLink(tenant_id=tenant, task_id=task.id, label_id=labels[i % 2].id))
                    if i == 3:
                        await db.delete(link)
        with pytest.raises(TypeError, match="Given stands for the value of a client"):
            await db.all(query(FilterOpen).where(FilterOpen.name == Given))
    app = App(Tasks, config=config, tokens=TOKENS)
    assert "query: limit?, cursor?, priority?, before?, late?, q?, starts?, label?  native" in explain(app)
    async with app.serve(**tls.files) as server:
        async def ids(asked: str, token: str = "blue") -> list[int]:
            reply = await tls.get(server.port, f"/tasks?limit=100&{asked}", token=token)
            assert reply.status == 200, reply.body
            return [row["id"] for row in reply.json["rows"]]

        assert await ids("priority=1") == [3, 1]
        assert await ids("before=2027-01-03") == [2]
        assert await ids("late=2027-01-03") == [2, 1]
        assert await ids("q=off") == [3, 1]
        # The signs of a pattern are plain characters.
        assert await ids("q=%25") == [1]
        assert await ids("q=_") == [2]
        assert await ids("q=%5C") == [3]
        assert await ids("q=%27") == []
        assert await ids("starts=50") == [4, 1] and await ids("starts=p") == []
        assert await ids("label=1") == [3, 1] and await ids("label=2") == [2]
        assert await ids("label=1&priority=1&before=2027-01-04&q=y") == [3]
        # Another tenant: its own rows, and no way to those of the first by a label.
        assert await ids("q=off", "green") == [7, 5]
        assert await ids("label=1", "green") == [] and await ids("label=3", "green") == [7, 5]
        reply = await tls.get(server.port, "/tasks?q=0&limit=1", token="blue")
        assert await ids(f"q=0&cursor={reply.json['next_cursor']}") == [1]
        for asked in ("before=soon", "q=", f"q={'a' * 101}", "label=x", "priority=5"):
            reply = await tls.get(server.port, f"/tasks?{asked}", token="blue")
            assert (reply.status, reply.json["error"]["fields"][0]["field"]) == (400, asked.split("=")[0]), asked


async def test_only_postgresql_answers_a_page_in_the_engine(tls, tmp_path) -> None:
    config = {"database": {"kind": "sqlite", "name": str(tmp_path / "x.db")}}
    with pytest.raises(StartupError, match="run in the engine, so they need"):
        async with App(Tasks, config=config, tokens=TOKENS).serve(**tls.files):
            pass
