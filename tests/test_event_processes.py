"""Event delivery with killed and concurrent workers on PostgreSQL."""

import asyncio
import json
import signal
import sys
from pathlib import Path
from time import perf_counter

from vector2 import Db, event_id, job_id, listen, unit
from vector2.testing import TestApp

from test_events import Accounting, Delivery, Placed, Receipt, application, effects, record, seed
from test_job_processes import completed, terminate
import pytest
from vector2.core.osfs import selector_loop_factory

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="uses POSIX signals and worker processes")

hold = False


@unit
class Stalled:
    db: Db

    @listen(Placed, retries=1, deadline="15s")
    async def apply(self, order: Placed) -> None:
        await record(self.db, "stalled", order)
        if hold:
            print(f"staged {event_id()} {job_id()}", flush=True)
            await asyncio.sleep(10)


async def worker():
    global hold
    config = json.loads(sys.stdin.readline())
    hold = config["role"] == "stalled"
    listeners = (Stalled,) if config["role"] in ("stalled", "recover") else (Accounting, Receipt, Delivery)
    app = application(config["database"], *listeners)
    async with app.serve_jobs(manual=True, persist_pulse=False) as runner:
        runner.advance_clock(config["offset"])
        print("ready", flush=True)
        if config["barrier"]:
            barrier = Path(config["barrier"])
            while not barrier.exists():
                await asyncio.sleep(0.01)
        print(await runner.run_due(max_jobs=config["limit"]), flush=True)


async def start(database, role, *, offset=0, limit=1, barrier=None):
    child = await asyncio.create_subprocess_exec(
        sys.executable, __file__, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        child.stdin.write(json.dumps({
            "database": database, "role": role, "offset": offset, "limit": limit,
            "barrier": str(barrier) if barrier else None,
        }).encode() + b"\n")
        await child.stdin.drain()
        child.stdin.close()
        async with asyncio.timeout(15):
            ready = await child.stdout.readline()
            assert ready == b"ready\n", (await child.stderr.read()).decode()
        return child
    except BaseException:
        await terminate(child)
        raise


async def test_listener_effect_is_committed_once_after_sigkill(database):
    settings = await seed(database)
    async with TestApp(application(database, Stalled)) as test:
        reply = await test.call("Orders.place", {"number": 11})
        assert reply.status == 200
    first = await start(database, "stalled")
    recovered = None
    try:
        async with asyncio.timeout(6):
            label, identifier, delivery = (await first.stdout.readline()).decode().split()
        assert label == "staged" and identifier == reply.json
        first.kill()
        assert await first.wait() == -signal.SIGKILL
        assert await effects(settings) == []
        recovered = await start(database, "recover", offset=3)
        assert await completed(recovered) == 1
        assert await effects(settings) == [{"event_id": identifier, "job_id": delivery,
                                            "listener": "stalled", "order_id": 11}]
        print("SIGKILL after staged insert: uncommitted effects 0; recovered effects 1 with identical event and job IDs")
    finally:
        await terminate(first)
        if recovered is not None:
            await terminate(recovered)


async def test_two_workers_commit_3000_distinct_listener_effects(database, tmp_path):
    settings = await seed(database)
    async with TestApp(application(database, Accounting, Receipt, Delivery)) as test:
        reply = await test.call("Orders.bulk", {"size": 1000}, timeout=25)
        assert reply.status == 200 and len(set(reply.json)) == 1000
    barrier = tmp_path / "workers-ready"
    workers = []
    try:
        for _ in range(2):
            workers.append(await start(database, "bulk", limit=3000, barrier=barrier))
        started = perf_counter()
        barrier.touch()
        counts = await asyncio.gather(*(completed(child) for child in workers))
        elapsed = perf_counter() - started
        assert sum(counts) == 3000 and min(counts) > 0
        rows = await effects(settings)
        assert len({r["job_id"] for r in rows}) == 3000
        assert [(r["event_id"], r["listener"], r["order_id"]) for r in rows] == [
            (identifier, listener, i)
            for i, identifier in enumerate(reply.json)
            for listener in ("accounting", "delivery", "receipt")
        ]
        print(f"1000 events, 3000 effects in {elapsed:.3f}s ({3000 / elapsed:.1f}/s); worker counts {counts}")
    finally:
        await asyncio.gather(*(terminate(child) for child in workers))


if __name__ == "__main__":
    asyncio.run(worker(), loop_factory=selector_loop_factory())
