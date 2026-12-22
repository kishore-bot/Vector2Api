"""Bounded, worker-local database diagnostics. Never store SQL or bound values."""

import asyncio
import hashlib
import logging
import time
from collections import OrderedDict, defaultdict
from dataclasses import asdict, dataclass

log = logging.getLogger("vector2")
_LIMIT = 65536


@dataclass(slots=True)
class _Stat:
    fingerprint: str
    route: str
    count: int = 0
    rows: int = 0
    total_ms: float = 0
    failures: int = 0


class Monitor:
    """Own query counters on the same event loop that delivers database results."""

    def __init__(self, native, read_only):
        self.native = native
        self.role = "replica" if read_only else "primary"
        self.queries = OrderedDict()
        self.pressure = False
        self.overdue = False
        self.timeouts = 0

    def record(self, sql, route, started, rows):
        # The SQL contains placeholders. Even handwritten constants and comments
        # are discarded here, before any diagnostics can reach logs or a caller.
        fingerprint = hashlib.blake2s(sql.encode(), digest_size=12).hexdigest()
        key = (fingerprint, route)
        stat = self.queries.get(key)
        if stat is None:
            if len(self.queries) >= _LIMIT:
                self.queries.popitem(last=False)
            stat = self.queries[key] = _Stat(fingerprint, route)
        else:
            self.queries.move_to_end(key)
        stat.count += 1
        stat.rows += rows or 0
        stat.failures += int(rows is None)
        stat.total_ms += (time.perf_counter() - started) * 1000

    def snapshot(self):
        routes = defaultdict(list)
        for item in self.queries.values():
            if item.route != "<outside>":
                routes[item.fingerprint].append(item.route)
        return {
            "pool": self.native.pool_stats(),
            "queries": [asdict(item) for item in self.queries.values()],
            "duplicates": {key: sorted(names) for key, names in routes.items() if len(names) > 1},
        }

    async def watch(self, threshold):
        """Sample without taking a database connection. Warn once per episode."""
        while True:
            await asyncio.sleep(0.1)
            pool = self.native.pool_stats()
            pressure = pool["waiting"] > 0 or pool["timeouts"] > self.timeouts
            overdue = pool["in_use"] > 0 and pool["oldest_ms"] > threshold * 1000
            if pressure and not self.pressure:
                log.warning("%s pool pressure: %d waiting, %d timeouts. Check slow reads and transaction length",
                            self.role, pool["waiting"], pool["timeouts"])
            if overdue and not self.overdue:
                log.warning("%s possible connection leak: oldest lease %d ms. Check long queries and open transactions",
                            self.role, pool["oldest_ms"])
            self.pressure, self.overdue = pressure, overdue
            self.timeouts = pool["timeouts"]
