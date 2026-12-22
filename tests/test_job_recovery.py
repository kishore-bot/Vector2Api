"""Crash budgets and rolling job versions on PostgreSQL."""

import asyncio
import signal

import pytest

from vector2 import App, Db, job, job_id, unit
from vector2.data.db import open_db
from vector2.jobs.store import JobStore

from test_job_processes import completed, effects, queued, start, terminate
from test_jobs import seed
import sys

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="uses POSIX signals and worker processes")

async def test_every_sigkill_consumes_one_attempt(database, tmp_path):
    settings = await seed(database)
    identifier, = await queued(database, pause=True, retries=2)
    started = 0
    async with open_db(settings) as db:
        store = JobStore(db)
        for attempt in range(1, 4):
            child = await start(database, lease=1, hold=tmp_path / "hold", offset=2 * (attempt - 1))
            try:
                async with asyncio.timeout(6):
                    staged = await child.stdout.readline()
                    assert staged == b"effect staged\n", (await child.stderr.read()).decode()
                started += 1
                child.kill()
                assert await child.wait() == -signal.SIGKILL
            finally:
                await terminate(child)
            assert [(r["id"], r["state"], r["attempt"]) for r in await store.list()] == [
                (identifier, "running", attempt),
            ]
        replacement = await start(database, lease=1, offset=6)
        try:
            assert await completed(replacement) == 0
        finally:
            await terminate(replacement)
        assert await store.list() == []
        assert [(r["id"], r["attempt"], r["error_code"]) for r in await store.list(dead=True)] == [
            (identifier, 3, "E_JOB_CRASHED"),
        ]
    assert started == 3
    assert await effects(settings) == []


async def test_graceful_drain_keeps_the_attempt(database):
    settings = await seed(database)
    started = asyncio.Event()

    @unit
    class Work:
        db: Db

        @job(retries=0)
        async def pause(self) -> None:
            await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])
            started.set()
            await asyncio.sleep(60)

    app = App(Work, config={"database": database})
    item = app._graph.jobs["Work.pause"]
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier = await store.enqueue(item.name, item.schema, item.encode({}), retries=0, priority=0)
        async with app.serve_jobs(manual=True, persist_pulse=False) as runner:
            attempt = asyncio.create_task(runner.run_due())
            try:
                async with asyncio.timeout(5):
                    await started.wait()
                    await runner.drain(timeout=0)
                    assert await attempt == 1
            finally:
                attempt.cancel()
                await asyncio.gather(attempt, return_exceptions=True)
        claim = await store.claim([item.name], 10)
        assert (claim.id, claim.attempt) == (identifier, 1)
    assert await effects(settings) == []


def _versions(database):
    @unit
    class Versioned:
        db: Db

        @job(retries=5)
        async def handle(self, value: int) -> None:
            assert value == 42
            await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])

    old = App(Versioned, config={"database": database})

    @unit
    class Versioned:
        db: Db

        @job(retries=5)
        async def handle(self, value: str) -> None:
            assert value == "new"
            await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])

    return old, App(Versioned, config={"database": database})


@pytest.mark.parametrize("version", [0, 1], ids=["new-worker-old-job", "old-worker-new-job"])
async def test_two_live_versions_defer_incompatible_work(database, version):
    settings = await seed(database)
    apps = _versions(database)
    compatible, incompatible = apps[version], apps[1 - version]
    name = "Versioned.handle"
    definition = compatible._graph.jobs[name]
    assert definition.schema != incompatible._graph.jobs[name].schema
    async with open_db(settings) as db:
        store = JobStore(db)
        payload = definition.encode({"value": (42, "new")[version]})
        identifier = await store.enqueue(name, definition.schema, payload, retries=5, priority=0)
        async with (
            incompatible.serve_jobs(manual=True, persist_pulse=False) as different,
            compatible.serve_jobs(manual=True, persist_pulse=False) as matching,
        ):
            different.advance_clock(60)
            assert await different.run_due(max_jobs=1) == 1
            assert [(r["id"], r["state"], r["attempt"]) for r in await store.list()] == [
                (identifier, "pending", 1),
            ]
            rows, _ = await db._run(
                "SELECT extract(epoch FROM due_at - mismatch_since)::float8 AS delay "
                "FROM vector2_jobs WHERE id = $1", [identifier],
            )
            assert rows == [{"delay": 1.0}]
            assert await matching.run_due() == 0
            matching.advance_clock(62)
            assert await matching.run_due() == 1
            assert await store.list(dead=True) == []
    assert await effects(settings) == [identifier]


async def test_schema_mismatch_grace_period_survives_worker_restart(database):
    settings = await seed(database)
    old, new = _versions(database)
    item = new._graph.jobs["Versioned.handle"]
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier = await store.enqueue(item.name, item.schema, item.encode({"value": "new"}),
                                         retries=5, priority=0)
        async with old.serve_jobs(manual=True, persist_pulse=False) as runner:
            assert await runner.run_due() == 1
        restarted, _ = _versions(database)
        async with restarted.serve_jobs(manual=True, persist_pulse=False) as runner:
            runner.advance_clock(890)
            assert await runner.run_due() == 1
            assert [(r["id"], r["state"], r["attempt"]) for r in await store.list()] == [
                (identifier, "pending", 1),
            ]
            runner.advance_clock(20)
            assert await runner.run_due() == 1
            assert [(r["id"], r["attempt"], r["error_code"]) for r in await store.list(dead=True)] == [
                (identifier, 1, "E_JOB_SCHEMA_MISMATCH"),
            ]
            assert await store.retry(identifier)
            assert await runner.run_due() == 1
            assert await store.list(dead=True) == []
    assert await effects(settings) == []


async def test_compatible_retry_restarts_schema_mismatch_grace_period(database):
    settings = await seed(database)
    async with open_db(settings) as db:
        store = JobStore(db)
        name = "Versioned.handle"
        identifier = await store.enqueue(name, "expected", "{}", retries=5, priority=0)
        first = await store.claim([name], 10)
        assert await store.defer_mismatch(first)
        matching = await store.claim([name], 10, offset=2)
        assert await store.fail(matching, error=("Retry", "E_JOB", name), delay=1000)
        later = await store.claim([name], 10, offset=1005)
        assert await store.defer_mismatch(later)
        assert [(row["id"], row["attempt"], row["state"]) for row in await store.list()] == [
            (identifier, 2, "pending"),
        ]
        assert await store.list(dead=True) == []
