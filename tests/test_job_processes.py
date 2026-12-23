"""Independent process and lease tests against real PostgreSQL."""

import asyncio
import json
import os
import signal
import sys
from datetime import UTC, datetime
from pathlib import Path
from time import perf_counter, time

import pytest

from vector2 import App, Db, job, job_id, unit
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.jobs.store import JobStore

from test_jobs import seed
from vector2.core.osfs import selector_loop_factory

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="uses POSIX signals and worker processes")

@unit
class Work:
    db: Db

    @job(concurrency=16, deadline="15s")
    async def finish(self, pause: bool = False) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])
        if pause and worker_hold:
            print("effect staged", flush=True)
            while not worker_hold.exists():
                await asyncio.sleep(0.01)

    @job(cron="30 1 * * *", timezone="America/New_York")
    async def scheduled(self) -> None:
        await self.db._run("INSERT INTO job_effects VALUES ($1)", [job_id()])


worker_hold = None


def application(database, lease=2):
    return App(Work, config={
        "database": database, "jobs": {"lease_seconds": lease, "concurrency": 8},
    })


async def worker():
    global worker_hold
    config = json.loads(sys.stdin.readline())
    worker_hold = Path(config["hold"]) if config.get("hold") else None
    app = application(config["database"], config["lease"])
    async with app.serve_jobs(manual=True, persist_pulse=False) as runner:
        runner.advance_clock(config["offset"])
        print("ready", flush=True)
        if config.get("barrier"):
            barrier = Path(config["barrier"])
            while not barrier.exists():
                await asyncio.sleep(0.01)
        print(await runner.run_due(max_jobs=config["limit"]), flush=True)


async def start(database, *, lease=2, hold=None, offset=0, limit=1, barrier=None):
    child = await asyncio.create_subprocess_exec(
        sys.executable, __file__, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    child.stdin.write(json.dumps({
        "database": database, "lease": lease, "hold": str(hold) if hold else None, "offset": offset,
        "limit": limit, "barrier": str(barrier) if barrier else None,
    }).encode() + b"\n")
    await child.stdin.drain()
    child.stdin.close()
    try:
        async with asyncio.timeout(15):
            assert await child.stdout.readline() == b"ready\n"
    except BaseException:
        await terminate(child)
        raise
    return child


async def terminate(child):
    if child.returncode is None:
        child.kill()
    await child.wait()


async def completed(child):
    async with asyncio.timeout(30):
        output, error = await child.communicate()
    assert child.returncode == 0, error.decode()
    return int(output.decode().strip())


async def queued(database, n=1, *, pause=False, retries=0):
    settings = Config({"database": database}).database
    item = application(database)._graph.jobs["Work.finish"]
    async with open_db(settings) as db:
        store = JobStore(db)
        return [
            await store.enqueue(item.name, item.schema, item.encode({"pause": pause}), retries=retries, priority=0)
            for _ in range(n)
        ]


async def effects(settings):
    async with open_db(settings) as db:
        rows, _ = await db._run("SELECT id FROM job_effects ORDER BY id", [])
        return [row["id"] for row in rows]


@pytest.mark.parametrize("stop", ["kill", "lease-expiry"])
async def test_interrupted_worker_cannot_commit(database, tmp_path, stop):
    settings = await seed(database)
    expected = await queued(database, pause=True, retries=1)
    hold = tmp_path / "continue-job"
    stalled = await start(database, lease=0.6, hold=hold)
    recovered = None
    try:
        async with asyncio.timeout(6):
            assert await stalled.stdout.readline() == b"effect staged\n"
        if stop == "kill":
            stalled.kill()
            assert await stalled.wait() == -signal.SIGKILL
        else:
            stalled.send_signal(signal.SIGSTOP)
        await asyncio.sleep(0.9)
        assert await effects(settings) == []
        if stop == "lease-expiry":
            hold.touch()
            stalled.send_signal(signal.SIGCONT)
            assert await completed(stalled) == 1
            assert await effects(settings) == []
        recovered = await start(database, lease=1)
        assert await completed(recovered) == 1
        assert await effects(settings) == expected
    finally:
        await terminate(stalled)
        if recovered is not None:
            await terminate(recovered)


async def test_two_workers_commit_one_thousand_distinct_jobs(database, tmp_path):
    settings = await seed(database)
    identifiers = await queued(database, 1000)
    barrier = tmp_path / "workers-ready"
    workers = []
    try:
        for _ in range(2):
            workers.append(await start(database, limit=1000, barrier=barrier))
        started = perf_counter()
        barrier.touch()
        counts = await asyncio.gather(*(completed(child) for child in workers))
        elapsed = perf_counter() - started
        assert sum(counts) == 1000 and min(counts) > 0
        assert sorted(identifiers) == await effects(settings)
        print(f"{sum(counts)} jobs in {elapsed:.3f}s ({1000 / elapsed:.1f} jobs/s); worker counts {counts}")
    finally:
        await asyncio.gather(*(terminate(child) for child in workers))


async def test_renewed_lease_cannot_be_claimed_by_second_process(database, tmp_path):
    settings = await seed(database)
    expected = await queued(database, pause=True)
    hold = tmp_path / "let-healthy-worker-finish"
    first = await start(database, lease=0.6, hold=hold)
    second = None
    try:
        async with asyncio.timeout(6):
            assert await first.stdout.readline() == b"effect staged\n"
        await asyncio.sleep(0.9)
        second = await start(database, lease=0.6)
        assert await completed(second) == 0
        hold.touch()
        assert await completed(first) == 1
        assert await effects(settings) == expected
    finally:
        await terminate(first)
        if second is not None:
            await terminate(second)


async def test_two_processes_schedule_both_folds_once(database, tmp_path):
    settings = await seed(database)
    # Start on the first Sunday of November, before the repeated hour.
    year = max(2027, datetime.now(UTC).year + 1)
    first = next(datetime(year, 11, day, 5, 30, tzinfo=UTC) for day in range(1, 8)
                 if datetime(year, 11, day).weekday() == 6)
    for index, delta in enumerate((-60, 5, 3605)):
        barrier = tmp_path / f"schedule-ready-{index}"
        offset = first.timestamp() + delta - time()
        workers = []
        try:
            for _ in range(2):
                workers.append(await start(database, offset=offset, barrier=barrier))
            barrier.touch()
            counts = await asyncio.gather(*(completed(child) for child in workers))
            assert sum(counts) == int(index > 0)
        finally:
            await asyncio.gather(*(terminate(child) for child in workers))
    async with open_db(settings) as db:
        rows, _ = await db._run(
            "SELECT scheduled_for FROM vector2_jobs WHERE name='Work.scheduled' ORDER BY scheduled_for", [],
        )
    assert [r["scheduled_for"].timestamp() for r in rows] == [first.timestamp(), first.timestamp() + 3600]
    assert len(await effects(settings)) == 2


async def test_jobs_cli_supervises_workers_and_redacts_queue(database, tmp_path):
    settings = await seed(database)
    expected = await queued(database)
    database_source = (
        'import json, os\n'
        'from test_job_processes import application\n'
        'app = application(json.loads(os.environ["VECTOR_TEST_JOB_DATABASE"]))\n'
    )
    (tmp_path / "app.py").write_text(database_source, encoding="utf-8")
    env = os.environ | {
        "VECTOR_TEST_JOB_DATABASE": json.dumps(database),
        "PYTHONPATH": os.pathsep.join([str(Path(__file__).parent), os.environ.get("PYTHONPATH", "")]),
    }

    async def cli(*args):
        return await asyncio.create_subprocess_exec(
            sys.executable, "-m", "vector2.cli.main", "jobs", *args, cwd=tmp_path, env=env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )

    worker = await cli("run", "--workers", "2")
    try:
        async with asyncio.timeout(15):
            assert await worker.stdout.readline() == b"running jobs (2 workers)\n"
            async with open_db(settings) as db:
                store = JobStore(db)
                while not any(row["state"] == "done" for row in await store.list()):
                    await asyncio.sleep(0.01)
        worker.terminate()
        async with asyncio.timeout(10):
            assert await worker.wait() == 0
    finally:
        await terminate(worker)

    marker = "fixture dead letter payload"
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier = await store.enqueue("Work.finish", "unknown", json.dumps({"marker": marker}),
                                         retries=0, priority=0)
        claim = await store.claim(["Work.finish"], 10)
        assert await store.fail(claim, error=("JobArguments", "E_JOB_ARGUMENTS", "Work.finish"))

    listing = await cli("list")
    out, error = await listing.communicate()
    assert listing.returncode == 0, error.decode()
    assert [row["id"] for row in json.loads(out)] == expected
    listing = await cli("dead")
    out, error = await listing.communicate()
    assert listing.returncode == 0, error.decode()
    assert [row["id"] for row in json.loads(out)] == [identifier]
    assert marker.encode() not in out + error
    denied = await cli("retry", identifier, "--flavor", "release")
    _, error = await denied.communicate()
    assert denied.returncode == 1 and b"--confirm" in error
    retry = await cli("retry", identifier)
    out, error = await retry.communicate()
    assert retry.returncode == 0 and identifier.encode() in out, error.decode()
    drop = await cli("drop", identifier)
    out, error = await drop.communicate()
    assert drop.returncode == 0 and identifier.encode() in out, error.decode()


if __name__ == "__main__":
    asyncio.run(worker(), loop_factory=selector_loop_factory())
