"""Opt-in comparison of a manually filtered P24 query and a P25 tenant query."""

import asyncio
import contextlib
from statistics import median, quantiles

from test_auth import auth_material, provider

import vector2
from vector2 import App, Caller, Db, Model, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db

SCOPED = hasattr(vector2, "unscoped")


class BenchEntry(Model, **({"tenant": True} if SCOPED else {})):
    id: int = key()
    tenant_id: str
    value: int


@unit(path="/")
class Entries:
    db: Db

    @query(**({"allow": "entries:read"} if SCOPED else {}))
    async def total(self, caller: Caller) -> int:
        if SCOPED:
            return await self.db.count(BenchEntry)
        return await self.db.count(query(BenchEntry).where(BenchEntry.tenant_id == caller.tenant))


async def test_count_latency(tls, provider, database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(BenchEntry)
        with getattr(vector2, "unscoped", contextlib.nullcontext)():
            await db.sql(t"""INSERT INTO {BenchEntry} (tenant_id, value)
                SELECT CASE WHEN n % 2 = 0 THEN 'blue' ELSE 'green' END, n
                FROM generate_series(1,1000) n""")
    app = App(Entries, config=provider.config() | {"database": database})
    jwt = provider.token(permissions=["entries:read"])
    async with app.serve(**tls.files) as server:
        cmd = tls.curl(server.port, "/total", "-H", "@-", "-w",
                       "\t%{response_code}\t%{time_starttransfer}\t%{num_connects}\n")
        proc = await asyncio.create_subprocess_exec(
            *cmd, *([cmd[-1]] * 219), stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
        )
        try:
            async with asyncio.timeout(30):
                output, _ = await proc.communicate(f"Authorization: Bearer {jwt}\n".encode())
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()
        assert proc.returncode == 0
    lines = output.decode().splitlines()
    assert len(lines) == 220
    samples = []
    for i, line in enumerate(lines):
        body, status, seconds, connections = line.split("\t")
        assert (body, status) == ("500", "200")
        if i >= 20:
            assert connections == "0"
            samples.append(float(seconds) * 1000)
    p95 = quantiles(samples, n=100, method="inclusive")[94]
    print(f"scoped={SCOPED} median={median(samples):.3f} ms p95={p95:.3f} ms")
