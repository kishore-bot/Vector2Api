"""Measure request CPU with identical HTTP/3 workloads across P30 and P34."""

import asyncio
import os
import time

from conftest import until

from vector2 import App, Model, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db


class BenchRow(Model, table="bench_rows"):
    id: int = key()
    value: int


@unit(path="/")
class Probe:
    @query(public=True, path="/python")
    def python(self) -> int:
        return 1

    native = query(BenchRow, public=True, path="/native").newest().page(10)


async def load(tls, port, route, count):
    command = tls.curl(port, route, "--parallel", "--parallel-max", "8",
                       "--write-out", "%{http_code}\n")
    url = command.pop()
    command.extend(["--output", "/dev/null", url] * count)
    process = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
    data, _ = await process.communicate()
    assert process.returncode == 0
    assert data.splitlines() == [b"200"] * count


async def test_request_cpu(tls, database):
    config = {"database": database}
    if hasattr(Config({}), "pulse"):
        config["pulse"] = {"enabled": False}
    async with open_db(Config(config).database) as db:
        await db.create_tables(BenchRow)
        await db.sql(t"INSERT INTO {BenchRow} (value) SELECT n FROM generate_series(1, 200) n")

    duration = float(os.environ.get("VECTOR_REQUEST_CPU_SECONDS", "5"))
    async with App(Probe, config=config).serve(**tls.files) as server:
        expected_replies = {"/python": 1, "/native": list(range(200, 190, -1))}
        for route, expected in expected_replies.items():
            reply = await tls.get(server.port, route)
            assert reply.status == 200
            result = reply.json
            if route == "/native":
                result = [row["value"] for row in result["rows"]]
            assert result == expected

            await load(tls, server.port, route, 512)
            served_before = server.stats().served
            wall_start = time.perf_counter()
            cpu_start = time.process_time_ns()
            count = 0
            while count == 0 or time.perf_counter() - wall_start < duration:
                await load(tls, server.port, route, 2048)
                count += 2048
            await until(lambda: server.stats().served == served_before + count)
            cpu = time.process_time_ns() - cpu_start
            wall = time.perf_counter() - wall_start
            print(f"{route[1:]} {count} requests {wall:.3f} s {cpu / count / 1000:.3f} CPU us/request")
