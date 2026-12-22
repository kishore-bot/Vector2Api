"""The profile collector keeps fixed summaries and no application values."""

import json
import tracemalloc
from types import SimpleNamespace

from vector2.api.app import Stats
from vector2.runtime import profile_metrics


class Pulse:
    def __init__(self):
        self.retained = [record(10, 1)]
        self.dropped = 2
        self.reads = []

    def records(self, after):
        self.reads.append(after)
        return [item for item in self.retained if item["sequence"] > after]

    def snapshot(self):
        return {"records": self.retained, **self.stats()}

    def stats(self):
        return {"dropped": self.dropped}


def record(sequence, ns):
    return {
        "sequence": sequence, "duration_ns": ns, "in_flight": 9,
        "route": "/private-route-token", "tenant": "private-tenant-token",
        "spans": [{"kind": kind, "duration_ns": ns} for kind in
                  ("database", "cache", "outside", "response", "private-span-token")],
    }


def test_metrics_count_only_new_records_and_redact_values(monkeypatch):
    pulse = Pulse()
    counters = Stats(0, 20, 3, 2, 1)
    database = {"capacity": 2, "in_use": 0, "idle": 2, "waiting": 0,
                "timeouts": 5, "oldest_ms": 0, "dsn": "private-db-token"}
    server = SimpleNamespace(
        _pulse=pulse, _database=SimpleNamespace(pool_stats=lambda: database.copy()), stats=lambda: counters,
    )
    proc = {"VmRSS": 10, "VmHWM": 90, "read_bytes": 1000}
    monkeypatch.setattr(profile_metrics, "_proc", lambda path, fields, scale=1: {
        name: proc[name] * scale for name in fields if name in proc
    })
    pool = SimpleNamespace(_used=0, size=2, queue=3, name="private-pool-token")
    monkeypatch.setattr(profile_metrics.pools, "blocking", pool)

    metrics = profile_metrics.Metrics("concurrency")
    metrics.start(server)
    pulse.retained = [record(12, 10), record(13, 20)]
    pool._used = 5
    database.update(in_use=2, idle=0, waiting=3, oldest_ms=250)
    proc["VmRSS"] = 30
    metrics.sample(server, 0.2)
    metrics.sample(server, 0)
    counters = Stats(1, 24, 4, 3, 1)
    pulse.retained.append(record(14, 30))
    pulse.dropped += 1
    pool._used = 0
    database.update(in_use=1, idle=1, waiting=0, oldest_ms=5, timeouts=6)
    proc.update(VmRSS=20, read_bytes=1050)
    report = metrics.finish(server)

    assert pulse.reads == [10, 10, 13, 13]
    assert report["pulse"] == {"enabled": True, "dropped": 1, "missed": 1, "records": 3}
    for phase in ("request", "database", "cache", "outside", "response"):
        assert report["latency_ns"][phase] == {
            "count": 3, "total_ns": 60, "max_ns": 30, "p50_ns": 30, "p95_ns": 30, "p99_ns": 30,
        }
    assert report["latency_ns"]["admission"]["p99_ns"] is None
    assert report["runtime"] == {"served": 4, "shed": 1, "cancelled": 1,
                                 "refused_connections": 0, "in_flight": 1, "peak_in_flight": 9}
    assert report["workers"]["blocking"] == {
        "size": 2, "queue_capacity": 3, "peak_outstanding": 5,
        "peak_queue_lower_bound": 3, "saturation_samples": 2,
    }
    assert report["database"]["peak_waiting"] == 3
    assert report["database"]["peak_oldest_ms"] == 250
    assert report["database"]["timeouts"] == 1
    assert report["loop_lag_ns"]["stalls"] == 1
    assert report["loop_lag_ns"]["count"] == 2
    assert report["memory"]["rss_sampled_peak_bytes"] == 30 * 1024
    assert report["memory"]["rss_delta_bytes"] == 10 * 1024
    assert report["io"]["read_bytes"] == 50
    assert report["io"]["write_bytes"] is None
    assert "private-" not in json.dumps(report, allow_nan=False)


def test_memory_metrics_measure_retained_bytes_and_own_tracing(monkeypatch):
    monkeypatch.setattr(profile_metrics, "_proc", lambda *args: {})
    server = SimpleNamespace(_pulse=None, _database=None, stats=lambda: Stats(0, 0, 0, 0, 0))
    already_tracing = tracemalloc.is_tracing()
    metrics = profile_metrics.Metrics("memory")
    try:
        metrics.start(server)
        temporary = bytearray(256 * 1024)
        retained = bytearray(128 * 1024)
        del temporary
        report = metrics.finish(server)
        assert report["memory"]["python_traced_delta_bytes"] >= len(retained)
        assert isinstance(report["memory"]["python_allocated_blocks_delta"], int)
        peak = report["memory"]["python_traced_peak_delta_bytes"]
        if already_tracing:
            assert peak is None
        else:
            assert peak >= 384 * 1024
        assert tracemalloc.is_tracing() is already_tracing
        assert report["memory"]["rss_end_bytes"] is None
        assert report["database"] is None
    finally:
        if not already_tracing:
            tracemalloc.stop()
