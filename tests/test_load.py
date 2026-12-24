"""A row with its children in one query: `db.load` and `query(Model).get(View)`.

`test_one_orm.py` checks the same on every database. Here `load_in_parts`, which
sends plain queries, says what the single statement must give.
"""

import enum
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta, timezone
from decimal import Decimal
from typing import Annotated, Literal
from uuid import UUID

import pytest

from vector2 import App, Caller, Children, Count, Db, Deleted, MaxLen, Model, Ref, StartupError, Through, key, query, unit
from vector2.api.openapi import openapi
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError, Forbidden, NotFound
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.row import plan_row
from vector2.data.soft import with_deleted
from vector2.data.tenant import unscoped
from vector2.data.view import load_in_parts, view_of

TOKENS = {"blue": Caller("blue"), "green": Caller("green")}


class Mood(enum.Enum):
    GOOD = "good"
    BAD = "bad"


@dataclass
class Size:
    width: int
    names: list[str]


class Job(Model, tenant=True, table="l_jobs"):
    id: int = key()
    tenant_id: str
    title: str
    state: Literal["open", "done"] = "open"
    deleted_at: Deleted = None


class Step(Model, tenant=True, table="l_steps"):
    id: int = key()
    tenant_id: str
    job_id: Annotated[int, Ref(Job)]
    text: Annotated[str, MaxLen(9000)]
    rank: int = 0
    share: float = 0.5
    price: Decimal = Decimal("1.50")
    due: date | None = None
    at: datetime
    ident: UUID
    mood: Mood = Mood.GOOD
    size: Size
    done: bool = False
    deleted_at: Deleted = None


class Tag(Model, tenant=True, table="l_tags"):
    id: int = key()
    tenant_id: str
    name: str


class JobTag(Model, tenant=True, table="l_job_tags"):
    id: int = key()
    tenant_id: str
    job_id: Annotated[int, Ref(Job)]
    tag_id: Annotated[int, Ref(Tag)]


class Wait(Model, tenant=True, table="l_waits"):
    """A row of jobs that points at jobs twice."""

    id: int = key()
    tenant_id: str
    job_id: Annotated[int, Ref(Job)]
    other_id: Annotated[int, Ref(Job)]


class Plain(Model, table="l_plains"):
    id: UUID = key()
    name: str


class PlainPart(Model, table="l_plain_parts"):
    id: int = key()
    plain_id: Annotated[UUID, Ref(Plain)]


@dataclass
class StepView:
    id: int
    text: str
    rank: int
    share: float
    price: Decimal
    due: date | None
    at: datetime
    ident: UUID
    mood: Mood
    size: Size
    done: bool


@dataclass
class JobFull:
    id: int
    title: str
    state: Literal["open", "done"]
    steps: Annotated[list[StepView], Children(Step.job_id)]
    ranked: Annotated[list[int], Children(Step.job_id, Step.id, by=(Step.rank.desc(), Step.text))]
    tags: Annotated[list[Tag], Through(JobTag.job_id, JobTag.tag_id, by=Tag.name)]
    waits_for: Annotated[list[int], Children(Wait.job_id, Wait.other_id)]
    waited_by: Annotated[list[str], Through(Wait.other_id, Wait.job_id, Job.title)]
    steps_count: Annotated[int, Count(Step.job_id)]


@dataclass
class PlainFull:
    id: UUID
    name: str
    parts: Annotated[list[int], Children(PlainPart.plain_id, PlainPart.id)]


@dataclass
class Few:
    id: int
    steps: Annotated[list[int], MaxLen(2), Children(Step.job_id, Step.id)]


@unit
class Jobs:
    db: Db

    one = query(Job).get(JobFull)
    open_one = query(Job, path="/open/{id}").where(Job.state == "open").get(JobFull)
    few = query(Job, path="/few/{id}").get(Few)
    plain = query(Plain, path="/plain/{id}", public=True).get(PlainFull)

    @query(path="/py/{id}")
    async def python(self, id: int) -> JobFull:
        return await self.db.load(JobFull, id)

    @query(path="/parts/{id}")
    async def parts(self, id: int) -> JobFull:
        return await load_in_parts(self.db, view_of(JobFull), id)


def as_tenant(name: str):
    return batch._request.set(batch._Request("test", Caller(name), False, set()))


async def fill(db: Db) -> Plain:
    """Jobs 1 and 3 are blue's, 2 is green's, 4 is a deleted one of blue. Each
    table also holds rows that point across tenants, as damaged data would."""
    await db.create_tables(Job, Step, Tag, JobTag, Wait, Plain, PlainPart)
    zone = timezone(timedelta(hours=5, minutes=30))
    with unscoped():
        jobs = [await db.add(Job(tenant_id=t, title=n)) for t, n in
                (("blue", "one"), ("green", "two"), ("blue", 'three "3" \\ é'), ("blue", "four"))]
        for i in range(5):
            await db.add(Step(
                tenant_id="blue", job_id=1, text=("x" * 8000, "\n\t\"", "日本", "", "gone")[i], rank=i % 2,
                share=(0.1, 1e300, -0.0, 3.0, 1.0)[i], price=(Decimal("12.50"), Decimal("-0.001"), Decimal(10**30), Decimal(0), Decimal(1))[i],
                due=None if i else date(1, 1, 1), ident=UUID(int=i), mood=Mood.BAD if i else Mood.GOOD, done=bool(i),
                # Without parts of a second, and with, and from another zone.
                at=(datetime(2026, 1, 2, tzinfo=UTC), datetime(2026, 1, 2, 3, 4, 5, 120, tzinfo=UTC), datetime(1999, 12, 31, 23, tzinfo=zone))[i % 3],
                size=Size(i, ["a", "b"][:i % 3]),
            ))
        await db._run("UPDATE l_steps SET deleted_at = now() WHERE id = 5", [])
        await db._run("UPDATE l_jobs SET deleted_at = now() WHERE id = 4", [])
        for tenant, name in (("blue", "b"), ("blue", "a"), ("green", "g")):
            await db.add(Tag(tenant_id=tenant, name=name))
        await db._run("INSERT INTO l_job_tags (tenant_id, job_id, tag_id) VALUES "
                      "('blue',1,1),('blue',1,2),('blue',1,2),('blue',1,3),('green',1,3),('green',2,3)", [])
        rest = "job_id, rank, share, price, due, at, ident, mood, size, done"
        await db._run(f"INSERT INTO l_steps (tenant_id, text, {rest}) SELECT 'green', 'secret', {rest} FROM l_steps WHERE id = 1", [])
        await db._run("INSERT INTO l_waits (tenant_id, job_id, other_id) VALUES ('blue',1,3),('blue',3,1),('blue',4,1),('green',2,1)", [])
    assert len(jobs) == 4
    plain = await db.add(Plain(name="p"))
    await db.add(PlainPart(plain_id=plain.id))
    return plain


async def test_one_statement_gives_what_many_give(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        plain = await fill(db)
        sent = []
        run = db._run

        async def counted(sql, *rest, **more):
            sent.append(sql)
            return await run(sql, *rest, **more)

        db._run = counted
        token = as_tenant("blue")
        try:
            full = await db.load(JobFull, 1)
            assert len(sent) == 1
            assert full == await load_in_parts(db, view_of(JobFull), 1)
            assert len(sent) > 7
            assert [step.id for step in full.steps] == [1, 2, 3, 4]
            assert full.steps[0].text == "x" * 8000 and full.steps[2].price == Decimal(10**30)
            assert full.steps[2].at == datetime(1999, 12, 31, 17, 30, tzinfo=UTC)
            assert full.steps[1].mood is Mood.BAD and full.steps[1].size == Size(1, ["a"])
            assert full.ranked == [2, 4, 1, 3] or full.ranked == [4, 2, 1, 3]
            assert [tag.name for tag in full.tags] == ["a", "b"] and type(full.tags[0]) is Tag
            assert (full.waits_for, full.waited_by, full.steps_count) == ([3], ['three "3" \\ é'], 4)
            for job in (3, 1):
                assert await db.load(JobFull, job) == await load_in_parts(db, view_of(JobFull), job)
            for missing in (2, 4, 99):
                with pytest.raises(NotFound, match="there is no such Job"):
                    await db.load(JobFull, missing)
            with with_deleted():
                deleted = await db.load(JobFull, 1)
                assert deleted == await load_in_parts(db, view_of(JobFull), 1)
                assert (deleted.steps_count, len(deleted.waited_by)) == (5, 2)
            with unscoped():
                everyone = await db.load(JobFull, 1)
                assert everyone == await load_in_parts(db, view_of(JobFull), 1)
                assert (everyone.steps_count, len(everyone.tags)) == (5, 3)
            for load in (db.load(Few, 1), load_in_parts(db, view_of(Few), 1)):
                with pytest.raises(DatabaseError, match="column steps: has more than 2 rows"):
                    await load
            # A transaction sees its own writes.
            async with db.transaction():
                await db.add(Wait(job_id=3, other_id=3))
                assert (await db.load(JobFull, 3)).waits_for == [1, 3]
        finally:
            batch._request.reset(token)
        with pytest.raises(Forbidden):
            await db.load(JobFull, 1)
        assert await db.load(PlainFull, plain.id) == PlainFull(plain.id, "p", [1])


async def test_the_route_without_python_gives_the_same_bytes(database, tls) -> None:
    async with open_db(Config({"database": database}).database) as db:
        plain = await fill(db)
    app = App(Jobs, config={"database": database}, tokens=TOKENS)
    async with app.serve(**tls.files) as server:
        for token in ("blue", "green"):
            for number in ("1", "2", "3", "4", "99"):
                native, python, parts = [
                    await tls.get(server.port, f"/jobs/{path}{number}", token=token) for path in ("", "py/", "parts/")
                ]
                assert (native.status, native.body) == (python.status, python.body) == (parts.status, parts.body)
                assert native.status == (200 if (token, number) in {("blue", "1"), ("blue", "3"), ("green", "2")} else 404)
                assert "secret" not in native.body or token == "green"
        assert (await tls.get(server.port, "/jobs/1")).status == 401
        assert (await tls.get(server.port, "/jobs/open/1", token="blue")).status == 200
        # More rows than the list may have: an error, never a short list.
        assert (await tls.get(server.port, "/jobs/few/1", token="blue")).status == 500
        assert (await tls.get(server.port, "/jobs/few/3", token="blue")).json == {"id": 3, "steps": []}
        assert (await tls.get(server.port, f"/jobs/plain/{plain.id}")).json["parts"] == [1]


def test_the_plan_and_the_document() -> None:
    plan = plan_row(query(Job).get(Few), "here", False)
    assert plan.statement == (
        'SELECT r."id", ARRAY(SELECT ROW(c."id"::bigint) FROM "l_steps" c WHERE c."job_id" = r."id" '
        'AND c."tenant_id" = $1 AND c."deleted_at" IS NULL ORDER BY c."id" LIMIT 3) AS "steps" '
        'FROM "l_jobs" r WHERE "id" = $2 AND "tenant_id" = $3 AND "deleted_at" IS NULL'
    )
    assert plan.params == [("tenant",), ("key",), ("tenant",)]
    app = App(Jobs, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)
    paths = openapi(app)["paths"]
    schemas = [paths[f"/jobs/{path}{{id}}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"] for path in ("", "py/")]
    assert schemas[0]["required"] == schemas[1]["required"] == [*JobFull.__dataclass_fields__]


def view(hint, **more):
    """A class with one field `x` of this type, next to `id`."""
    cls = type("Bad", (), {"__annotations__": {"id": int, "x": hint, **more}, "__module__": __name__})
    return dataclass(cls)


@pytest.mark.parametrize(("cls", "message"), [
    (view(int), "has no Children, Through or Count"),
    (Job, "is a dataclass, not Job"),
    (view(Annotated[list[int], Children(Step.id, Step.id)]), "is no Ref"),
    (view(Annotated[list[int], Children]), r"write Children\(...\)"),
    (view(Annotated[list[int], Children(Step.job_id)]), "a list of single values needs the field to take"),
    (view(Annotated[int, Children(Step.job_id, Step.id)]), "suits a list"),
    (view(Annotated[str, Count(Step.job_id)]), "suits an int"),
    (view(Annotated[list[int], Children(Step.job_id, Tag.id)]), "only= is a field of Step"),
    (view(Annotated[list[int], Children(Step.job_id, Step.id, by=Tag.id)]), "by= takes fields of Step"),
    (view(Annotated[list[int], Children(Step.job_id, Step.id, by=Step.size)]), "stored as JSON"),
    (view(Annotated[list[int], Children(Step.job_id, Step.due)]), "may be None, so write `| None` here too"),
    (view(Annotated[list[str], Children(Step.job_id, Step.id)]), "another type than Step.id"),
    (view(Annotated[list[int], Through(JobTag.job_id, JobTag.job_id, Job.id)]), "needs two fields"),
    (view(Annotated[list[int], Through(JobTag.job_id, Wait.other_id, Job.id)]), "fields of one link model"),
    (view(Annotated[list[Few], Children(Wait.job_id)]), "has children of its own"),
    (view(Annotated[int, Count(Step.job_id)], y=Annotated[int, Count(PlainPart.plain_id)]), "belongs to Plain, but the others to Job"),
    (view(Annotated[int, Count(Step.job_id)], other=int), "Job has no field 'other'"),
    (view(Annotated[int, Count(Step.job_id)], title=int), "another type than Job.title"),
])
def test_a_wrong_class_is_refused(cls, message) -> None:
    with pytest.raises(StartupError, match=message):
        view_of(cls)


def test_wrong_routes_stop_the_start() -> None:
    for select, message in [
        (query(Tag).get(Few), "loads a Job, not a Tag"),
        (query(Job).only(Job.id).get(Few), "says what to show"),
        (query(Job, public=True).get(Few), "a tenant route needs a caller"),
    ]:
        with pytest.raises(StartupError, match=message):
            plan_row(select, "here", select.route.public)

    wrong = view(Annotated[int, Count(Step.id)])

    @unit
    class Late:
        @query(path="/")
        async def one(self) -> wrong:
            raise AssertionError

    with pytest.raises(StartupError, match="is no Ref"):
        App(Late, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)
