"""Jobs through the typed application API and a real PostgreSQL queue."""

import asyncio
import logging
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from uuid import UUID

import pytest

from vector2 import App, Caller, Contended, Db, Model, Secret, command, job, job_id, key, outside, query, unit, unscoped
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.devtools.guard.task import _contracts
from vector2.devtools.mcp.project import inspect_project
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError, StartupError
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.jobs.schedule import Schedule
from vector2.jobs.api import JobArguments
from vector2.jobs.store import JobStore
from vector2.testing import TestApp


class Entry(Model, tenant="tenant", table="job_test_entries"):
    id: int = key()
    tenant: str
    number: int


@dataclass
class Payload:
    value: str


@unit
class Jobs:
    db: Db
    command_attempts = 0
    seen_attempts = 0

    @job(allow="jobs:create", concurrency=4)
    async def add_entry(self, number: int) -> None:
        before = await self.db.count(Entry)
        assert before == number
        await self.db.add(Entry(number=number))

    @job(retries=2)
    async def reject(self, payload: Payload) -> None:
        self.seen_attempts += 1
        outside(payload.value)
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])
        raise RuntimeError(payload.value)

    @job(deadline="20ms", retries=0)
    async def slow(self) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])
        await asyncio.sleep(10)

    @job
    async def mark(self) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])

    @command(public=True)
    async def finish(self, again: bool) -> str:
        identifier = await self.mark.later()
        self.command_attempts += 1
        if self.command_attempts == 1:
            if again:
                raise Contended("retry fixture")
            raise RuntimeError("rollback fixture")
        return identifier

    @command
    async def enqueue_entry(self, number: int) -> str:
        # The scope is audited at enqueue, and never carried to dispatch.
        with unscoped():
            return await self.add_entry.later(number)

    @command(public=True)
    async def fail_later(self, value: str) -> str:
        return await self.reject.later(Payload(value), after="10m")

    @command(public=True)
    async def deadline(self) -> str:
        return await self.slow.later()


async def seed(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        for statement in (KEYS_TABLE, *JOB_DDL, "CREATE TABLE job_effects (id text)"):
            await db._run(statement, [])
        await db.create_tables(Entry)
    return settings


async def test_command_rollback_and_retry_enqueue_once(database):
    settings = await seed(database)
    config = {"database": database}
    tokens = {"green-test": Caller("green")}
    async with TestApp(App(Jobs, tokens=tokens, config=config)) as test:
        assert (await test.call("Jobs.finish", {"again": False})).status == 500
        assert await test.run_due_jobs() == 0
    async with TestApp(App(Jobs, tokens=tokens, config=config)) as test:
        reply = await test.call("Jobs.finish", {"again": True})
        assert reply.status == 200
        assert UUID(reply.json)
        assert await test.run_due_jobs() == 1
        assert await test.run_due_jobs() == 0
    async with open_db(settings) as db:
        assert (await db._run("SELECT id FROM job_effects", []))[0] == [{"id": reply.json}]


async def test_tenant_and_permission_are_applied_at_the_correct_time(database):
    settings = await seed(database)
    tokens = {
        tenant: Caller(tenant, f"{tenant}-user", ("jobs:create",)) for tenant in ("green", "blue")
    } | {"denied-test": Caller("blue")}
    async with TestApp(App(Jobs, tokens=tokens, config={"database": database})) as test:
        denied = await test.call("Jobs.enqueue_entry", {"number": 0}, token="denied-test")
        assert denied.status == 403
        for number in range(4):
            replies = await asyncio.gather(*(
                test.call("Jobs.enqueue_entry", {"number": number}, token=tenant)
                for tenant in ("green", "blue")
            ))
            assert [reply.status for reply in replies] == [200, 200]
            assert await test.run_due_jobs() == 2
        job = test._app._graph.jobs["Jobs.add_entry"]
        async with open_db(settings) as db:
            await JobStore(db).enqueue(job.name, job.schema, job.encode({"number": 4}), retries=0, priority=0)
        assert await test.run_due_jobs() == 1
    async with open_db(settings) as db:
        rows, _ = await db._run("SELECT tenant, number FROM job_test_entries ORDER BY tenant, number", [])
        assert rows == [{"tenant": tenant, "number": i} for tenant in ("blue", "green") for i in range(4)]
        assert (await JobStore(db).list(dead=True))[0]["error_code"] == "E_FORBIDDEN"


async def test_retries_deadline_redaction_and_clock(database, monkeypatch, caplog):
    settings = await seed(database)
    monkeypatch.setattr("vector2.jobs.runner.random.uniform", lambda *_: 1.0)
    caplog.set_level(logging.DEBUG)
    app = App(Jobs, tokens={"green-test": Caller("green")}, config={
        "database": database, "pulse": {"enabled": True, "sample_every": 1},
        "jobs": {"retry_base_seconds": 60, "retry_max_seconds": 90},
    })
    marker = "value reserved for the redaction assertion"
    async with TestApp(app) as test:
        reply = await test.call("Jobs.fail_later", {"value": marker})
        assert reply.status == 200
        assert await test.run_due_jobs() == 0
        test.advance_jobs("10m")
        assert await test.run_due_jobs() == 1
        test.advance_jobs("59s")
        assert await test.run_due_jobs() == 0
        test.advance_jobs("1s")
        assert await test.run_due_jobs() == 1
        test.advance_jobs("89s")
        assert await test.run_due_jobs() == 0
        test.advance_jobs("1s")
        assert await test.run_due_jobs() == 1
        assert await test.run_due_jobs() == 0
        assert (await test.call("Jobs.deadline")).status == 200
        async with asyncio.timeout(2):
            assert await test.run_due_jobs() == 1
        records = [r for r in test._jobs.pulse.records() if r["route"].startswith("job/")]
        assert len(records) == 4
        assert any(r["outcome"] == "deadline" for r in records)
        assert all(any(span["kind"] == "job" for span in r["spans"]) for r in records)
        assert marker not in repr(records)
    async with open_db(settings) as db:
        assert (await db._run("SELECT id FROM job_effects", []))[0] == []
        dead = await JobStore(db).list(dead=True)
        assert [(row["name"], row["attempt"]) for row in dead] == [("Jobs.slow", 1), ("Jobs.reject", 3)]
        assert marker not in repr(dead) + caplog.text


async def test_invalid_payload_is_dead_on_first_attempt(database):
    settings = await seed(database)
    app = App(Jobs, tokens={"green-test": Caller("green")}, config={"database": database})
    definition = app._graph.jobs["Jobs.reject"]
    async with open_db(settings) as db:
        await JobStore(db).enqueue(definition.name, definition.schema, '{"payload":2}', retries=2, priority=0)
    async with app.serve_jobs(manual=True) as runner:
        assert await runner.run_due() == 1
        assert await runner.run_due() == 0
        assert [(r["error_code"], r["attempt"]) for r in await runner.store.list(dead=True)] == [
            ("E_JOB_ARGUMENTS", 1),
        ]
        with pytest.raises(JobArguments, match="without Secret"):
            definition.encode({"payload": Secret("fixture")})
        with pytest.raises(JobArguments, match="64 KiB"):
            definition.encode({"payload": Payload("a" * (65 * 1024))})
        with pytest.raises(DatabaseError, match="SQL guard refused"):
            await runner.db._dicts(t"SELECT id FROM vector2_jobs")


def test_declared_job_needs_database_and_valid_schedule():
    @unit
    class OnlyJobs:
        @job
        async def tidy(self) -> None: ...

    with pytest.raises(StartupError, match=r"needs \[database\]"):
        App(OnlyJobs, config={})
    with pytest.raises(StartupError, match="five fields"):
        job(cron="* *", timezone="UTC")


def test_cron_folds_and_gaps():
    zone = "America/New_York"
    cron = Schedule(cron="30 1 * * *", timezone=zone)
    first = datetime(2027, 11, 7, 5, 30, tzinfo=UTC)
    second = datetime(2027, 11, 7, 6, 30, tzinfo=UTC)
    assert cron.next_after(datetime(2027, 11, 7, 5, tzinfo=UTC)) == first
    assert cron.next_after(first) == second
    assert cron.next_after(second) == datetime(2027, 11, 8, 6, 30, tzinfo=UTC)
    cron = Schedule(cron="30 2 * * *", timezone=zone)
    assert cron.next_after(datetime(2027, 3, 14, 5, tzinfo=UTC)) == datetime(2027, 3, 15, 6, 30, tzinfo=UTC)


def test_job_declarations_are_visible_without_http_routes(tmp_path: Path):
    file = tmp_path / "app.py"
    file.write_text(
        "from vector2 import App, job, unit\n"
        "@unit\nclass Mail:\n"
        "    @job\n    async def send(self, value: int) -> None: ...\n"
        "app = App(Mail)\n",
        encoding="utf-8",
    )
    codes = set()
    _contracts(tmp_path, codes)
    assert not codes
    project = inspect_project(tmp_path, include_routes=True)
    operation, = project["units"][0]["operations"]
    assert operation["kind"] == "job" and "path" not in operation
    app = App(Jobs, tokens={"green-test": Caller("green")}, config={"database": {"name": "db", "user": "vector"}})
    assert "Jobs.reject" in render(app)
    assert "job reject(payload)" in explain(app)
    assert all(op.name != "Jobs.reject" for op in app._operations)


async def test_app_without_jobs_never_starts_runner(monkeypatch):
    def refuse(*args, **kwargs):
        pytest.fail("the no-jobs app started a job runner")

    monkeypatch.setattr("vector2.jobs.runner.Runner", refuse)

    @unit
    class Status:
        @query(public=True)
        def ok(self) -> int:
            return 1

    async with TestApp(App(Status, config={})) as test:
        assert (await test.call("Status.ok")).json == 1
        assert await test.run_due_jobs() == 0
