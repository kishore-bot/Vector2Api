"""Numeric worker measurements for the local Pulse dashboard."""

import time

POOL_FIELDS = ("capacity", "in_use", "waiting", "oldest_ms", "timeouts")
CACHE_FIELDS = ("hits", "misses", "shared_waits", "evictions", "bytes")
TRANSPORT_FIELDS = ("http3_connections", "network_tasks")


class LiveMetrics:
    """Sample the server's counters on its owning asyncio thread."""

    def __init__(self, server, *, cache_stats=None):
        self._server = server
        self._cache_stats = cache_stats
        self._previous = None

    def __call__(self) -> dict:
        server = self._server
        stats = server.stats()
        now, cpu = time.monotonic(), time.process_time()
        requests_per_second = cpu_percent = None
        if self._previous is not None:
            previous_time, previous_cpu, previous_served = self._previous
            elapsed = now - previous_time
            if elapsed > 0:
                requests_per_second = (stats.served - previous_served) / elapsed
                cpu_percent = 100 * (cpu - previous_cpu) / elapsed
        self._previous = now, cpu, stats.served
        pulse = server._pulse.stats()
        pool = server._database.pool_stats() if server._database is not None else None
        sample = {
            "updated_at": time.time(),
            "requests_per_second": requests_per_second,
            "cpu_percent": cpu_percent,
            "in_flight": stats.in_flight,
            "queue_depth": server._native.queue_depth(),
            "served": stats.served,
            "shed": stats.shed,
            "cancelled": stats.cancelled,
            "dropped": pulse["dropped"],
            "overwritten": pulse["overwritten"],
            "pool": {name: pool[name] for name in POOL_FIELDS} if pool is not None else None,
            "transport": dict(zip(TRANSPORT_FIELDS, server.transport_activity(), strict=True)),
        }
        if self._cache_stats is not None:
            cache = self._cache_stats()
            if cache is not None:
                sample["cache"] = {name: cache[name] for name in CACHE_FIELDS}
        return sample
