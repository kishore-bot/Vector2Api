"""Measure P37 method and HTTP command latency against PostgreSQL."""

import asyncio
from statistics import median, quantiles
from time import perf_counter_ns

from vector2 import App, Db, cached, command, unit
from vector2.core.caching import cache_context
from vector2.data.batch import handler
from test_method_cache import seed


def report(label, samples):
    p95 = quantiles(samples, n=100, method="inclusive")[94]
    print(f"{label}: {len(samples)} calls, median {median(samples) / 1000:.2f} us, p95 {p95 / 1000:.2f} us")


async def test_method_and_command_cost(database, tls):
    await seed(database)
    calls, delay = 0, False

    @unit(path="/")
    class Cached:
        db: Db

        @cached(ttl="30s", tags=("price",), share="public")
        async def value(self) -> int:
            nonlocal calls
            calls += 1
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = 1", [])
            if delay:
                await asyncio.sleep(0.005)
            return rows[0]["amount"]

        @command(public=True, path="/price")
        async def price(self) -> int:
            return await self.value()

    @unit(path="/")
    class Uncached:
        db: Db

        @command(public=True, path="/price")
        async def price(self) -> int:
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = 1", [])
            return rows[0]["amount"]

    app = App(Cached, config={"database": database})
    async with app._graph.running():
        cache = app._graph.cache
        method = app._graph.values[app._graph.units[Cached]].value
        run = cache_context(handler(method, "Cached.value", None, True, False), lambda: cache)

        async def timed():
            start = perf_counter_ns()
            assert await run() == 10
            return perf_counter_ns() - start

        for label in ("hit", "miss"):
            await run()
            timings = []
            for i in range(120):
                if label == "miss":
                    cache.clear()
                value = await timed()
                if i >= 20:
                    timings.append(value)
            report(f"cached method {label}", timings)
        delay = True
        timings = []
        before = calls
        for _ in range(20):
            cache.clear()
            _, *waited = await asyncio.gather(*(timed() for _ in range(6)))
            timings.extend(waited)
        assert calls - before == 20
        report("shared wait with a 5 ms loader delay", timings)
    delay = False

    for label, instance in (("command with warm cache", app),
                            ("same command without cache", App(Uncached, config={"database": database}))):
        async with instance.serve(**tls.files) as server:
            command_line = tls.curl(server.port, "/price", "-X", "POST", "-w", "%{http_code} %{time_total}\n")
            url = command_line.pop()
            command_line.extend(["--output", "/dev/null", url] * 120)
            client = await asyncio.create_subprocess_exec(*command_line, stdout=asyncio.subprocess.PIPE)
            data, _ = await client.communicate()
            results = [line.split() for line in data.splitlines()]
            assert client.returncode == 0 and [status for status, _ in results] == [b"200"] * 120
            report(label, [float(duration) * 1e9 for _, duration in results[20:]])
