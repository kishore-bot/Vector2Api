"""Read-only PostgreSQL pools and sampled WAL replay progress."""

import asyncio
import contextlib
import dataclasses
import ipaddress
import logging
import re
import time
from collections import deque

from vector2.core.errors import DatabaseError, StartupError, VectorError

log = logging.getLogger("vector2")
_INTERVAL = 0.25

# A transaction timestamp grows old even when the standby has fully caught up.
# Sample the WAL frontier instead. pid is visible to a normal database role.
_HEALTH = """
SELECT pg_is_in_recovery() AS standby,
       EXISTS (SELECT FROM pg_stat_wal_receiver WHERE pid IS NOT NULL) AS connected,
       pg_last_wal_receive_lsn()::text AS received,
       pg_last_wal_replay_lsn()::text AS replayed
"""


def endpoints(addresses):
    """Parse up to 32 distinct hosts, with optional ports and bracketed IPv6."""
    if len(addresses) > 32:
        raise ValueError("database.replicas supports at most 32 servers")
    result = []
    for address in addresses:
        match = re.fullmatch(r"(\[[0-9a-fA-F:]+\]|[a-zA-Z0-9._-]+)(?::([0-9]{1,5}))?", address)
        if not match or not 1 <= int(match[2] or 5432) <= 65535:
            raise ValueError("database.replicas needs host or host:port with port 1 to 65535")
        host = match[1]
        if host.startswith("["):
            host = str(ipaddress.IPv6Address(host[1:-1]))
        pair = (host.lower(), int(match[2] or 5432))
        if pair in result:
            raise ValueError("duplicate address in database.replicas, list each server once")
        result.append(pair)
    return result


def _lsn(value):
    high, low = value.split("/")
    return int(high, 16) << 32 | int(low, 16)


class _Monitor:
    def __init__(self, db, lag):
        self.db = db
        self.lag = lag
        self.pending = deque(maxlen=14402)  # one hour at four samples/s
        self.healthy = None

    async def check(self, startup, frontier):
        try:
            async with asyncio.timeout(5 if startup else 1):
                rows, _ = await self.db._run(_HEALTH, [])
        except (VectorError, DatabaseError, TimeoutError):
            return False
        row = rows[0]
        if not row["standby"]:
            if startup:
                raise StartupError("database.replicas contains a primary, configure a physical standby")
            return False
        if not row["connected"] or not row["received"] or not row["replayed"] or frontier is None:
            return False
        now = time.monotonic()
        replayed = _lsn(row["replayed"])
        # A slow network can leave receive and replay equal even with a live
        # receiver. Include a sample of the primary's durable WAL as well.
        received = max(_lsn(row["received"]), frontier)
        while self.pending and self.pending[0][1] <= replayed:
            self.pending.popleft()
        if replayed >= received:
            return True
        if not self.pending or received != self.pending[-1][1]:
            self.pending.append((now, received))
        return self.healthy is True and now - self.pending[0][0] < self.lag


class _Group:
    def __init__(self, primary, monitors):
        self.primary = primary
        self.monitors = monitors
        self.available = []
        self.next = 0

    def pick(self):
        if not self.available:
            return None
        self.next %= len(self.available)
        db = self.available[self.next]
        self.next += 1
        return db

    def update(self, monitor, healthy):
        if healthy == monitor.healthy:
            return
        if not healthy or monitor.healthy is False:
            log.warning("database replica %d %s", self.monitors.index(monitor) + 1,
                        "available again" if healthy else "unavailable or behind, using fallback")
        monitor.healthy = healthy
        self.available = [m.db for m in self.monitors if m.healthy]
        self.primary._native.set_replicas([db._native for db in self.available])

    async def sample(self, startup=False):
        try:
            async with asyncio.timeout(1):
                rows, _ = await self.primary._run("SELECT pg_current_wal_flush_lsn()::text AS lsn", [])
                frontier = _lsn(rows[0]["lsn"])
        except (VectorError, DatabaseError, TimeoutError):
            frontier = None
        health = await asyncio.gather(*(m.check(startup, frontier) for m in self.monitors),
                                      return_exceptions=True)
        for result in health:
            if isinstance(result, BaseException):
                raise result
        for monitor, result in zip(self.monitors, health):
            self.update(monitor, result)

    async def watch(self):
        while True:
            await asyncio.sleep(_INTERVAL)
            await self.sample()


@contextlib.asynccontextmanager
async def routing(primary, settings, folder, connect):
    """Install healthy pools in the Python and native lanes for the app lifetime."""
    async with contextlib.AsyncExitStack() as stack:
        monitors = []
        for host, port in endpoints(settings.replicas):
            config = dataclasses.replace(settings, host=host, port=port, replicas=[])
            db = await stack.enter_async_context(connect(config, folder, read_only=True))
            monitors.append(_Monitor(db, settings.replica_max_lag))
        group = _Group(primary, monitors)
        await group.sample(startup=True)
        primary._replicas = group
        task = asyncio.create_task(group.watch())
        try:
            yield
        finally:
            primary._replicas = None
            primary._native.set_replicas([])
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
