"""Measure the same database command with zero, one and three event listeners."""

import asyncio
from decimal import Decimal
from statistics import median, quantiles
from uuid import uuid4

from vector2 import App, Db, command, publish, unit
from vector2.data.db import open_db

from test_events import Accounting, Delivery, Placed, Receipt, seed


@unit
class Baseline:
    db: Db

    @command(public=True, path="/place")
    async def place(self) -> str:
        await self.db._run("SELECT 1", [])
        return str(uuid4())


@unit
class Publisher:
    db: Db
    publishes = (Placed,)

    @command(public=True, path="/place")
    async def place(self) -> str:
        await self.db._run("SELECT 1", [])
        return await publish(Placed(order_id=1, total=Decimal("12.34")))


async def test_event_publish_command_latency(database, tls):
    settings = await seed(database)
    config = {"database": database}
    variants = [
        ("no events", "/baseline/place", App(Baseline, config=config)),
        ("zero listeners", "/publisher/place", App(Publisher, config=config)),
        ("one listener", "/publisher/place", App(Publisher, Accounting, config=config)),
        ("three listeners", "/publisher/place", App(Publisher, Accounting, Receipt, Delivery, config=config)),
    ]
    for label, path, app in variants:
        async with app._serve("127.0.0.1", 0, tls.cert, tls.key, None,
                              persist_pulse=False, manual_jobs=True) as server:
            if label in ("no events", "zero listeners"):
                assert server._jobs is None
            command_line = tls.curl(server.port, path, "--request", "POST", "--write-out", "%{http_code} %{time_total}\n")
            url = command_line.pop()
            command_line.extend(["--output", "/dev/null", url] * 120)
            client = await asyncio.create_subprocess_exec(*command_line, stdout=asyncio.subprocess.PIPE)
            async with asyncio.timeout(10):
                output, _ = await client.communicate()
        measurements = [line.split() for line in output.splitlines()]
        assert client.returncode == 0 and [code for code, _ in measurements] == [b"200"] * 120
        timings = [float(duration) * 1000 for _, duration in measurements[20:]]
        print(f"{label}: {len(timings)} HTTP/3 commands; median {median(timings):.3f} ms; "
              f"p95 {quantiles(timings, n=100, method='inclusive')[94]:.3f} ms")
    async with open_db(settings) as db:
        rows, _ = await db._run("SELECT count(*) AS total FROM vector2_jobs", [])
        assert rows == [{"total": 120 * (1 + 3)}]
