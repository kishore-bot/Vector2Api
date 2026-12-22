"""Compare HTTP latency while bounded job workers share the app's pool."""

import asyncio
from statistics import median, quantiles
from time import perf_counter
from types import SimpleNamespace

from conftest import until

from vector2 import App, Db, job, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.jobs.store import JobStore

from test_jobs import seed


@unit(path="/")
class Sample:
    db: Db

    @query(public=True, path="/check")
    async def check(self) -> int:
        rows, _ = await self.db._run("SELECT 1 AS answer", [])
        return rows[0]["answer"]


@unit
class Background:
    db: Db

    @job(concurrency=16)
    async def work(self) -> None:
        await self.db._run("SELECT 1", [])
        await asyncio.sleep(0.1)


async def test_http_with_busy_queue(database, tls):
    await seed(database)
    config = {"database": database | {"pool": 10}, "pulse": {"enabled": False}}

    async def probe(app, tag, *, busy=False):
        async with app.serve(**tls.files) as server:
            if busy:
                await until(lambda: len(server._jobs._active) == 8)
            # One curl process reuses its QUIC connection across requests.
            command = tls.curl(server.port, "/check", "--write-out", "%{http_code} %{time_total}\n")
            url = command.pop()
            command.extend(["--output", "/dev/null", url] * 120)
            client = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
            async with asyncio.timeout(10):
                data, _ = await client.communicate()
            results = [line.split() for line in data.splitlines()]
            assert client.returncode == 0 and [status for status, _ in results] == [b"200"] * 120
            times = [float(duration) * 1e6 for _, duration in results[20:]]
            if busy:
                assert server._jobs._active
            print(f"{tag}: 100 HTTP measurements, median {median(times):.1f} us, "
                  f"p95 {quantiles(times, n=100, method='inclusive')[94]:.1f} us")

    await probe(App(Sample, config=config), "app without declared jobs")
    idle = App(Sample, Background, config=config)
    await probe(idle, "app with idle queue")
    definition = idle._graph.jobs["Background.work"]
    async with open_db(Config(config).database) as db:
        store = JobStore(db)
        for _ in range(500):
            await store.enqueue(definition.name, definition.schema, definition.encode({}), retries=0, priority=0)
    await probe(App(Sample, Background, config=config), "app with busy queue", busy=True)


async def test_claim_latency_and_throughput_with_200k_waiting(database):
    await seed(database)
    names = [f"job_{i}" for i in range(5)]
    async with open_db(Config({"database": database}).database) as db:
        await db._run(
            """WITH jobs AS (
                INSERT INTO vector2_jobs (id, name, schema, state, attempt, retries, priority, due_at, generation)
                SELECT 'job_' || n, 'job_' || (n % 5), 'v1', 'pending', 1, 1, n % 7, now(), 0
                FROM generate_series(1, 200000) n RETURNING id
            ) INSERT INTO vector2_job_payloads (id, payload) SELECT id, '{}' FROM jobs""", [],
        )
        for table in ("vector2_jobs", "vector2_job_payloads"):
            await db._run(f"ANALYZE {table}", [])

        async def explain(sql, values, **_):
            rows, _ = await db._run("EXPLAIN (ANALYZE, BUFFERS) " + sql, values)
            plan = "\n".join(row["QUERY PLAN"] for row in rows)
            print(plan)
            assert "Index Scan using vector2_jobs_pending" in plan
            return [], 0

        await JobStore(SimpleNamespace(_run=explain)).claim(names, 60)
        jobs = JobStore(db)
        claim_times = []
        started = perf_counter()
        for i in range(1050):
            before_claim = perf_counter()
            claim = await jobs.claim(names, 60)
            assert claim is not None
            if i >= 50:
                claim_times.append((perf_counter() - before_claim) * 1000)
            async with db.transaction():
                assert await jobs.done(claim)
        elapsed = perf_counter() - started
        print(f"200k waiting (5 names, 7 priorities): claim median {median(claim_times):.3f} ms, "
              f"p95 {quantiles(claim_times, n=100, method='inclusive')[94]:.3f} ms; "
              f"{1050 / elapsed:.1f} jobs claimed and completed/s, one client")
        assert median(claim_times) < 5
