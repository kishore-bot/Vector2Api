"""Real PostgreSQL coverage for P35 persistence and the P21 upgrade path."""

import asyncio
import importlib
from datetime import timedelta
from types import SimpleNamespace

import pytest

from vector2.config.settings import Config
from vector2.devtools.guard.task import _migrations
from vector2.core.errors import CliError, Invalid, StartupError
from vector2.data.db import open_db
from vector2.data.migrate import run
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.data.migrate.history import read
from vector2.jobs.runner import JobSettings, Runner
from vector2.jobs.store import JobStore


async def _create(db):
    for sql in (KEYS_TABLE, *JOB_DDL):
        await db._run(sql, [])
    return JobStore(db)


async def test_reviewed_upgrade_preserves_p21_history_and_data(database, tmp_path, monkeypatch, postgres):
    app = SimpleNamespace(_config=Config({"database": database}), _graph=SimpleNamespace(keys_db=False, jobs=[]))
    await run(app, tmp_path, "migrate")
    old = read(tmp_path / "migrations")
    async with open_db(app._config.database) as db:
        with pytest.raises(StartupError, match="vector db"):
            await JobStore(db).check()
        await db._run("INSERT INTO vector2_idempotency (tenant, route, key, digest) VALUES ('a','b','c','d')", [])
    app._graph.jobs.append("welcome")
    old_ddl = (
        JOB_DDL[0].replace("        mismatch_since timestamptz,\n", ""),
        "CREATE INDEX vector2_jobs_pending ON vector2_jobs (state, name, priority, due_at, id)",
        *(sql for sql in JOB_DDL[1:] if not sql.startswith((
            "CREATE INDEX vector2_jobs_pending", "CREATE INDEX vector2_jobs_crashed",
            "CREATE INDEX vector2_idempotency_made",
        ))),
    )
    with monkeypatch.context() as legacy:
        migration_catalog = importlib.import_module("vector2.data.migrate.catalog")
        legacy.setattr(migration_catalog, "JOB_DDL", old_ddl)
        assert "Generated 0002" in await run(app, tmp_path, "generate")
        review = await run(app, tmp_path, "inspect")
        assert "Applied 1 migration" in await run(app, tmp_path, "apply", approve=review.rsplit("--approve ", 1)[1])
    historical = read(tmp_path / "migrations")
    async with open_db(app._config.database) as db:
        job_id = await JobStore(db).enqueue("welcome", "v1", "{}", retries=1, priority=0)
    assert "Generated 0003" in await run(app, tmp_path, "generate")
    with pytest.raises(CliError, match="--approve"):
        await run(app, tmp_path, "apply")
    review = await run(app, tmp_path, "inspect")
    assert "CREATE INDEX \"vector2_idempotency_made\"" in review
    token = review.rsplit("--approve ", 1)[1]
    assert "Applied 1 migration" in await run(app, tmp_path, "apply", approve=token)
    codes = set()
    _migrations(tmp_path, codes)
    assert not codes
    assert historical[:1] == old
    assert read(tmp_path / "migrations")[:2] == historical
    async with open_db(app._config.database) as db:
        await JobStore(db).check()
        assert (await db._run("SELECT digest FROM vector2_idempotency", []))[0] == [{"digest": "d"}]
        assert (await JobStore(db).claim(["welcome"], 20)).id == job_id
    app._graph.jobs.clear()
    assert "Models match" in await run(app, tmp_path, "status")
    async with open_db(Config({"database": postgres}).database) as db:
        await db._run("CREATE DATABASE test_job_history_replay", [])
    app._config = Config({"database": postgres | {"name": "test_job_history_replay"}})
    review = await run(app, tmp_path, "inspect")
    assert "Applied 3 migration" in await run(app, tmp_path, "apply", approve=review.rsplit("--approve ", 1)[1])
    assert "Models match" in await run(app, tmp_path, "status")


async def test_enqueue_atomic_and_completion_fenced(database):
    async with open_db(Config({"database": database}).database) as db:
        jobs = await _create(db)
        await db._run("CREATE TABLE effects (id text PRIMARY KEY)", [])
        with pytest.raises(ValueError, match="rollback"):
            async with db.transaction():
                await jobs.enqueue("welcome", "v1", "{}", retries=2, priority=4)
                raise ValueError("rollback")
        assert await jobs.list() == []
        job_id = await jobs.enqueue("welcome", "v1", '{"arg":"test value"}', tenant="a", user_id="u",
                                    retries=2, priority=4)
        first = await jobs.claim(["welcome"], 20)
        assert first.id == job_id and first.tenant == "a" and first.user_id == "u" and first.attempt == 1
        assert first.payload == '{"arg":"test value"}'
        assert await jobs.claim(["welcome"], 20) is None
        second = await jobs.claim(["welcome"], 20, offset=21)
        assert second.id == first.id and second.lease > first.lease and second.attempt == 2
        assert not await jobs.renew(first, 20)
        assert not await jobs.release(first)
        assert not await jobs.fail(first, error=("Invalid", "E_JOB", "welcome"))
        with pytest.raises(ValueError, match="lost lease"):
            async with db.transaction():
                await db._run("INSERT INTO effects VALUES ($1)", [job_id])
                if not await jobs.done(first):
                    raise ValueError("lost lease")
        async with db.transaction():
            await db._run("INSERT INTO effects VALUES ($1)", [job_id])
            assert await jobs.done(second)
        assert (await db._run("SELECT id FROM effects", []))[0] == [{"id": job_id}]
        assert await jobs.claim(["welcome"], 20, offset=100) is None
        assert [row["state"] for row in await jobs.list()] == ["done"]
        assert (await db._run("SELECT id FROM vector2_job_payloads", []))[0] == []


async def test_retry_delay_dead_metadata_and_admin(database):
    async with open_db(Config({"database": database}).database) as db:
        jobs = await _create(db)
        with pytest.raises(Invalid, match="65536"):
            await jobs.enqueue("welcome", "v1", "é" * 32769, retries=1, priority=0)
        low = await jobs.enqueue("welcome", "v1", "{}", retries=1, priority=1)
        high = await jobs.enqueue("welcome", "v1", '{"arg":"test value"}', retries=1, priority=2)
        claim = await jobs.claim(["welcome"], 120)
        assert claim.id == high
        assert not await jobs.drop(high)
        assert await jobs.drop(low)
        assert await jobs.fail(claim, error=("Invalid", "E_JOB", "welcome"), delay=60)
        assert await jobs.claim(["welcome"], 120, offset=30) is None
        retry = await jobs.claim(["welcome"], 120, offset=61)
        assert retry.id == high and retry.attempt == 2
        assert await jobs.fail(retry, error=("Invalid", "E_JOB", "welcome"), delay=60)
        assert await jobs.list() == []
        dead = await jobs.list(dead=True)
        assert [(r["id"], r["error_type"], r["error_code"], r["error_place"]) for r in dead] == [
            (high, "Invalid", "E_JOB", "welcome"),
        ]
        assert all(key not in dead[0] for key in ("payload", "tenant", "user_id"))
        assert "test value" not in repr(dead)
        columns, _ = await db._run(
            "SELECT payload FROM vector2_job_payloads WHERE id = $1", [high],
        )
        assert len(columns) == 1  # The private payload remains available for retry.
        assert await jobs.retry(high)
        assert not await jobs.retry(high)
        again = await jobs.claim(["welcome"], 120)
        assert again.id == high and again.attempt == 1
        assert await jobs.release(again)
        fresh = await jobs.claim(["welcome"], 120)
        assert fresh.lease > again.lease and fresh.attempt == 1


async def test_lease_expiry_fences_waiter_after_rollback(database):
    async with open_db(Config({"database": database}).database) as db:
        jobs = await _create(db)
        await jobs.enqueue("welcome", "v1", "{}", retries=1, priority=0)
        claim = await jobs.claim(["welcome"], 0.5)
        with pytest.raises(ValueError, match="unlock"):
            async with db.transaction():
                await db._run("SELECT id FROM vector2_jobs WHERE id = $1 FOR UPDATE", [claim.id])
                waiter = asyncio.create_task(jobs.release(claim))
                await asyncio.sleep(0.7)
                assert not waiter.done()
                raise ValueError("unlock")
        assert not await waiter
        recovered = await jobs.claim(["welcome"], 20)
        assert recovered.lease > claim.lease


async def test_competing_schedulers_coalesce_missed_slots(database):
    async with open_db(Config({"database": database}).database) as db:
        jobs = await _create(db)

        def tick(offset):
            return jobs.scheduled("tick", "v1", "{}", retries=1, priority=0, schedule_key="tick-hourly",
                                  next_after=lambda now: now + timedelta(hours=1), offset=offset)

        assert not any(await asyncio.gather(*(tick(0) for _ in range(8))))
        assert sum(await asyncio.gather(*(tick(4 * 3600) for _ in range(8)))) == 1
        assert not await tick(4 * 3600)
        assert sum(await asyncio.gather(*(tick(6 * 3600) for _ in range(8)))) == 1
        assert len(await jobs.list()) == 2


async def test_tidy_is_bounded_and_skips_pending_work(database):
    async with open_db(Config({"database": database}).database) as db:
        jobs = await _create(db)
        pending = await jobs.enqueue("welcome", "v1", "{}", retries=0, priority=0)
        await db._run(
            "INSERT INTO vector2_idempotency (tenant, route, key, digest, made) "
            "SELECT 'a','b',id::text,'c',now()-interval '1 day' FROM generate_series(1,101) AS id", [],
        )
        await db._run(
            "INSERT INTO vector2_jobs (id, name, schema, state, attempt, retries, priority, due_at, "
            "generation, finished_at) SELECT state || id, 'welcome', 'v1', state, 1, 0, 0, now(), 0, "
            "now()-interval '10 days' FROM generate_series(1,101) AS id CROSS JOIN (VALUES ('done'),('dead')) s(state)",
            [],
        )
        async with db.transaction():
            await db._run("SELECT id FROM vector2_jobs WHERE id = 'done1' FOR UPDATE", [])
            await db._run("SELECT key FROM vector2_idempotency WHERE key = '1' FOR UPDATE", [])
            assert await jobs.tidy(finished_days=1, dead_days=1, key_hours=1) == 301
        assert await jobs.tidy(finished_days=1, dead_days=1, key_hours=1) == 2
        assert await jobs.tidy(finished_days=1, dead_days=1, key_hours=1) == 0
        assert [row["id"] for row in await jobs.list()] == [pending]


async def test_tidy_keeps_up_with_100_completions_and_keys_per_second(database):
    async with open_db(Config({"database": database}).database) as db:
        await _create(db)
        runner = Runner(db, {}, JobSettings())
        loop = asyncio.get_running_loop()
        sql = """WITH ids AS (SELECT generate_series($1::bigint, $1::bigint + 4) AS n),
            jobs AS (
                INSERT INTO vector2_jobs (id, name, schema, state, attempt, retries, priority, due_at,
                    generation, finished_at)
                SELECT n::text, 'welcome', 'v1', 'done', 1, 0, 0, now(), 1, now() - interval '8 days' FROM ids
            ) INSERT INTO vector2_idempotency (tenant, route, key, digest, made)
              SELECT 'a','b',n::text,'c',now() - interval '2 days' FROM ids"""
        async with runner.running():
            started = loop.time()
            for batch in range(220):
                await asyncio.sleep(max(0, started + batch / 20 - loop.time()))
                await db._run(sql, [batch * 5])
            finished = loop.time()
            rows, _ = await db._run(
                "SELECT (SELECT count(*) FROM vector2_jobs) AS jobs, "
                "(SELECT count(*) FROM vector2_idempotency) AS keys", [],
            )
            print(f"Retention at {1100 / (finished - started):.1f}/s per class: "
                  f"inserted 1100 each, remaining {rows[0]}")
            assert rows[0]["jobs"] < 200 and rows[0]["keys"] < 200
