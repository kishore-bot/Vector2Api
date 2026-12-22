"""P35 dispatch, lease renewal and schedule polling against PostgreSQL."""

import asyncio
from collections import Counter
from datetime import timedelta
from types import SimpleNamespace

import pytest

from vector2 import App, Db, job, job_id, unit
from vector2.data.db import open_db
from vector2.jobs.runner import JobSettings, Runner
from vector2.testing import TestApp

from test_jobs import seed


@unit
class DispatchJobs:
    db: Db

    @job(concurrency=8, priority=7)
    async def wide(self) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])

    @job(concurrency=1)
    async def narrow(self) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])


async def _enqueue(runner, method, *, priority=None):
    item = runner.definitions[f"DispatchJobs.{method}"]
    return await runner.store.enqueue(
        item.name, item.schema, item.encode({}), retries=0, priority=item.priority if priority is None else priority,
    )


async def test_run_due_rescans_when_last_active_type_frees_slot_during_claim(database, monkeypatch):
    await seed(database)
    app = App(DispatchJobs, config={"database": database, "jobs": {"concurrency": 9}})
    async with TestApp(app) as client:
        runner = client._jobs
        ids = [await _enqueue(runner, "wide") for _ in range(16)]
        first = await _enqueue(runner, "narrow", priority=1)
        second = await _enqueue(runner, "narrow")
        allow_finish = asyncio.Event()
        reproduced = False
        claim = runner.store.claim
        run_attempt = runner._attempt

        async def gated_attempt(job_claim, lost):
            if job_claim.id == first:
                await allow_finish.wait()
            await run_attempt(job_claim, lost)

        async def claim_with_completion(names, *args, **kwargs):
            nonlocal reproduced
            job_claim = await claim(names, *args, **kwargs)
            if job_claim is None and "DispatchJobs.narrow" not in names and not reproduced:
                assert runner._by_type["DispatchJobs.narrow"] == 1
                allow_finish.set()
                await asyncio.gather(*runner._active)
                assert not runner._active
                assert runner._by_type["DispatchJobs.narrow"] == 0
                reproduced = True
            return job_claim

        monkeypatch.setattr(runner, "_attempt", gated_attempt)
        monkeypatch.setattr(runner.store, "claim", claim_with_completion)
        async with asyncio.timeout(5):
            started = await client.run_due_jobs()
        assert reproduced
        assert started == 18
        effects, _ = await runner.db._run("SELECT id FROM job_effects", [])
        assert Counter(row["id"] for row in effects) == Counter([*ids, first, second])


async def test_heartbeat_retries_transient_failures_and_job_commits(database, monkeypatch):
    await seed(database)
    app = App(DispatchJobs, config={"database": database, "jobs": {"lease_seconds": 1}})
    async with app.serve_jobs(manual=True) as runner:
        identifier = await _enqueue(runner, "wide")
        renewed = asyncio.Event()
        renew = runner.store.renew
        run_attempt = runner._attempt
        calls = 0

        async def renew_after_errors(*args, **kwargs):
            nonlocal calls
            calls += 1
            if calls <= 2:
                raise OSError("simulated transient database failure")
            result = await renew(*args, **kwargs)
            if result:
                renewed.set()
            return result

        async def wait_for_renewal(job_claim, lost):
            await renewed.wait()
            await run_attempt(job_claim, lost)

        monkeypatch.setattr(runner.store, "renew", renew_after_errors)
        monkeypatch.setattr(runner, "_attempt", wait_for_renewal)
        async with asyncio.timeout(3):
            assert await runner.run_due() == 1
        assert calls == 3
        rows, _ = await runner.db._run("SELECT id FROM job_effects", [])
        assert rows == [{"id": identifier}]


@pytest.mark.parametrize("hang", [False, True])
async def test_heartbeat_respects_expiry_when_renewal_keeps_failing(database, monkeypatch, hang):
    await seed(database)
    app = App(DispatchJobs, config={"database": database, "jobs": {"lease_seconds": 0.9}})
    async with app.serve_jobs(manual=True) as runner:
        identifier = await _enqueue(runner, "wide")
        calls = 0
        when_cancelled = []

        async def fail_renew(*args, **kwargs):
            nonlocal calls
            calls += 1
            if hang:
                await asyncio.Event().wait()
            raise OSError("simulated persistent database failure")

        async def run_until_cancelled(job_claim, lost):
            try:
                await asyncio.Event().wait()
            finally:
                assert lost.is_set()
                rows, _ = await runner.db._run(
                    "SELECT extract(epoch FROM lease_until - clock_timestamp())::float8 AS left "
                    "FROM vector2_jobs WHERE id = $1", [job_claim.id],
                )
                when_cancelled.append(rows[0]["left"])

        monkeypatch.setattr(runner.store, "renew", fail_renew)
        monkeypatch.setattr(runner, "_attempt", run_until_cancelled)
        async with asyncio.timeout(3):
            assert await runner.run_due(max_jobs=1) == 1
        if hang:
            assert calls == 1
        else:
            assert calls > 1
        assert len(when_cancelled) == 1
        assert -0.15 < when_cancelled[0] < 0.25
        assert (await runner.store.list())[0]["id"] == identifier
        assert (await runner.store.list())[0]["state"] == "running"


async def test_idle_worker_statement_rate_with_twenty_schedules(database, monkeypatch):
    settings = await seed(database)
    schedule = SimpleNamespace(key="hourly", next_after=lambda now: now + timedelta(hours=1))
    definitions = {
        f"Hourly.{i}": SimpleNamespace(name=f"Hourly.{i}", schema="v1", schedule=schedule,
                                       encode=lambda _: "{}", retries=0, priority=0, concurrency=1)
        for i in range(20)
    }

    async with open_db(settings) as db:
        calls = Counter()
        run = db._run

        async def count_statements(sql, *args, **kwargs):
            kind = "schedule" if "vector2_job_schedules" in sql else "other"
            if "pg_try_advisory_xact_lock" in sql:
                # The native pool sends BEGIN, two SET LOCALs and COMMIT.
                calls["schedule"] += 4
                kind = "schedule"
            calls[kind] += 1
            return await run(sql, *args, **kwargs)

        monkeypatch.setattr(db, "_run", count_statements)
        runner = Runner(db, definitions, JobSettings())
        first_pass = asyncio.Event()
        poll = runner._schedule

        async def scheduled():
            await poll()
            first_pass.set()

        monkeypatch.setattr(runner, "_schedule", scheduled)
        loop = asyncio.get_running_loop()
        async with runner.running():
            async with asyncio.timeout(5):
                await first_pass.wait()
            # Wait for the initial retention sweep before measuring steady state.
            await asyncio.sleep(0.1)
            calls.clear()
            start = loop.time()
            await asyncio.sleep(2)
            duration = loop.time() - start
            print(f"20 idle schedules over {duration:.3f}s: {calls['schedule']} schedule statements "
                  f"({calls['schedule'] / duration:.2f}/s), {sum(calls.values()) / duration:.2f} total/s")
            assert calls["schedule"] == 0
            assert calls["other"] >= 6
        async with runner.running(manual=True):
            await runner._schedule()
            calls.clear()
            runner.advance_clock(7200)
            await runner._schedule()
            assert len(await runner.store.list()) == 20
            assert calls["schedule"] > 0
