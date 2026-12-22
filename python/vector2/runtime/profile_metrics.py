"""Bounded counters and timing distributions for a local profiling run."""

import math
import sys
import time
import tracemalloc

from vector2.runtime import pools

_PHASES = (
    "request", "admission", "security", "validation", "body", "endpoint",
    "native", "database", "cache", "outside", "file", "lock_wait", "serialization", "response",
    "manual", "job", "event",
)
_COUNTERS = ("served", "shed", "cancelled", "refused_connections")
_DB_GAUGES = ("capacity", "in_use", "idle", "waiting", "oldest_ms")
_IO_FIELDS = ("read_bytes", "write_bytes", "rchar", "wchar", "syscr", "syscw")
_STALL_NS = 100_000_000
_MAX_NS = (1 << 64) - 1


class _Histogram:
    # Binary buckets store an upper bound for each rank while totals stay exact.
    def __init__(self):
        self.buckets = [0] * 65
        self.count = self.total = self.maximum = 0

    def add(self, ns: int) -> None:
        self.buckets[min(ns.bit_length(), 64)] += 1
        self.count += 1
        self.total += ns
        self.maximum = max(self.maximum, ns)

    def report(self) -> dict:
        return {
            "count": self.count, "total_ns": self.total, "max_ns": self.maximum,
            **{f"p{p}_ns": self._percentile(p) for p in (50, 95, 99)},
        }

    def _percentile(self, p: int) -> int | None:
        rank = (p * self.count + 99) // 100
        if rank:
            for index, count in enumerate(self.buckets):
                rank -= count
                if rank <= 0:
                    return min(self.maximum, (1 << index) - 1)
        return None


def _proc(path: str, fields: tuple[str, ...], scale: int = 1) -> dict[str, int]:
    """Read numeric values from a fixed set of Linux proc counters."""
    values = {}
    try:
        with open(path, encoding="ascii", errors="replace") as file:
            for line in file:
                key, _, value = line.partition(":")
                if key in fields:
                    try:
                        values[key] = int(value.split()[0]) * scale
                    except (IndexError, ValueError):
                        continue
    except OSError:
        pass
    return values


def _rss() -> dict[str, int]:
    return _proc("/proc/self/status", ("VmRSS", "VmHWM"), 1024)


class Metrics:
    """Collect worker-local profile metrics without retaining execution records."""

    def __init__(self, mode: str):
        self._memory_mode = mode == "memory"
        self._owns_trace = False
        self._histograms = {phase: _Histogram() for phase in _PHASES}
        self._lag = _Histogram()
        self._stalls = self._samples = 0
        self._cursor = self._missed = 0
        self._peak_in_flight = 0
        self._peak_rss = None
        self._peak_database = {}
        self._worker_peaks = {"blocking": 0, "cpu": 0}
        self._worker_saturation_samples = {"blocking": 0, "cpu": 0}

    def start(self, server) -> None:
        """Capture baselines and start depth-one allocation tracing in memory mode."""
        self._runtime_start = server.stats()
        self._database_start = self._database(server)
        self._rss_start = _rss()
        self._io_start = _proc("/proc/self/io", _IO_FIELDS)
        self._dropped_start = 0
        if server._pulse is not None:
            snapshot = server._pulse.snapshot()
            if snapshot["records"]:
                self._cursor = snapshot["records"][-1]["sequence"]
            self._dropped_start = snapshot["dropped"]
            del snapshot
        self._take_sample(server)
        if self._memory_mode:
            if not tracemalloc.is_tracing():
                tracemalloc.start(1)
                self._owns_trace = True
            self._traced_start = tracemalloc.get_traced_memory()[0]
            self._blocks_start = sys.getallocatedblocks()
        self._cpu_start = time.process_time_ns()
        self._start = time.monotonic_ns()

    def sample(self, server, lag_seconds: float) -> None:
        """Consume newly retained timings and sample lag and worker pressure."""
        if math.isfinite(lag_seconds):
            lag = int(min(_MAX_NS, max(0, lag_seconds) * 1_000_000_000))
            self._lag.add(lag)
            self._stalls += lag >= _STALL_NS
        self._take_sample(server)

    def finish(self, server) -> dict:
        """Collect remaining metrics, stop owned allocation tracing and return a report."""
        try:
            memory = self._memory()
        finally:
            if self._owns_trace:
                tracemalloc.stop()
                self._owns_trace = False
        elapsed = time.monotonic_ns() - self._start
        cpu = time.process_time_ns() - self._cpu_start
        self._take_sample(server)
        memory.update({
            "rss_start_bytes": self._rss_start.get("VmRSS"),
            "rss_end_bytes": self._rss_last.get("VmRSS"),
            "rss_delta_bytes": self._delta(self._rss_start, self._rss_last, "VmRSS"),
            "rss_sampled_peak_bytes": self._peak_rss,
            "rss_process_high_water_bytes": self._rss_last.get("VmHWM"),
        })
        runtime = {
            name: getattr(self._runtime_last, name) - getattr(self._runtime_start, name)
            for name in _COUNTERS
        }
        runtime.update(in_flight=self._runtime_last.in_flight, peak_in_flight=self._peak_in_flight)
        io = _proc("/proc/self/io", _IO_FIELDS)
        dropped = 0 if server._pulse is None else server._pulse.stats()["dropped"] - self._dropped_start
        return {
            "elapsed_ns": elapsed,
            "process_cpu_ns": cpu,
            "sample_count": self._samples,
            "pulse": {"enabled": server._pulse is not None, "dropped": dropped,
                      "missed": self._missed, "records": self._histograms["request"].count},
            "latency_ns": {phase: histogram.report() for phase, histogram in self._histograms.items()},
            "loop_lag_ns": {**self._lag.report(), "stall_threshold_ns": _STALL_NS, "stalls": self._stalls},
            "runtime": runtime,
            "workers": {
                name: {"size": pool.size, "queue_capacity": pool.queue,
                       "peak_outstanding": self._worker_peaks[name],
                       "peak_queue_lower_bound": max(0, self._worker_peaks[name] - pool.size),
                       "saturation_samples": self._worker_saturation_samples[name]}
                for name, pool in self._pools()
            },
            "database": self._database_report(),
            "memory": memory,
            # Linux proc fields include logical bytes and syscall counts as well as storage bytes.
            "io": {name: self._delta(self._io_start, io, name) for name in _IO_FIELDS},
        }

    @staticmethod
    def _delta(start: dict, end: dict, name: str) -> int | None:
        return end[name] - start[name] if name in start and name in end else None

    @staticmethod
    def _pools() -> tuple:
        return (("blocking", pools.blocking), ("cpu", pools.cpu))

    @staticmethod
    def _database(server) -> dict | None:
        return server._database.pool_stats() if server._database is not None else None

    def _database_report(self) -> dict | None:
        if self._database_last is None:
            return None
        return {
            **{name: self._database_last[name] for name in _DB_GAUGES},
            **{f"peak_{name}": self._peak_database[name] for name in ("in_use", "waiting", "oldest_ms")},
            "timeouts": self._delta(self._database_start or {}, self._database_last, "timeouts"),
        }

    def _memory(self) -> dict:
        if not self._memory_mode or not tracemalloc.is_tracing():
            return {}
        current, peak = tracemalloc.get_traced_memory()
        blocks = sys.getallocatedblocks()
        return {
            "python_traced_end_bytes": current,
            "python_traced_delta_bytes": current - self._traced_start,
            "python_traced_peak_delta_bytes": peak - self._traced_start if self._owns_trace else None,
            "python_allocated_blocks_delta": blocks - self._blocks_start,
        }

    def _take_sample(self, server) -> None:
        self._samples += 1
        self._runtime_last = server.stats()
        self._peak_in_flight = max(self._peak_in_flight, self._runtime_last.in_flight)
        self._rss_last = _rss()
        if (rss := self._rss_last.get("VmRSS")) is not None:
            self._peak_rss = max(self._peak_rss or 0, rss)
        self._database_last = self._database(server)
        if self._database_last is not None:
            for name in ("in_use", "waiting", "oldest_ms"):
                self._peak_database[name] = max(self._peak_database.get(name, 0), self._database_last[name])
        for name, pool in self._pools():
            # Read an instantaneous count without competing for the submit lock.
            outstanding = pool._used
            self._worker_peaks[name] = max(self._worker_peaks[name], outstanding)
            self._worker_saturation_samples[name] += outstanding >= pool.size + pool.queue
        self._consume(server._pulse)

    def _consume(self, pulse) -> None:
        if pulse is None:
            return
        for record in pulse.records(self._cursor):
            sequence = record["sequence"]
            self._missed += sequence - self._cursor - 1
            self._cursor = sequence
            if not (record["route"] or "").startswith("job/"):
                self._histograms["request"].add(record["duration_ns"])
            if record["in_flight"] is not None:
                self._peak_in_flight = max(self._peak_in_flight, record["in_flight"])
            for span in record["spans"]:
                name = span["kind"]
                if name != "request" and (histogram := self._histograms.get(name)) is not None:
                    histogram.add(span["duration_ns"])
