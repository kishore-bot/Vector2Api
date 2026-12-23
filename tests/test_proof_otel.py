"""P55 proof: our OTLP/HTTP exports reach an official OpenTelemetry Collector (contrib).

Needs a running collector (see `tests/proof/otel-collector.yaml`): set VECTOR_TEST_OTEL_URL to its
OTLP/HTTP base (for example http://127.0.0.1:4318) and VECTOR_TEST_OTEL_OUT to the file its `file`
exporter writes. Without both, the tests skip. Protobuf needs the `otel` extra.
"""

import asyncio
import json
import os
import time
import uuid
from pathlib import Path

import pytest

from vector2.observe import trace_context
from vector2.observe.otel import Exporter, trace_spans
from vector2.web.metrics import Sample
from vector2.core.osfs import selector_loop_factory

URL = os.environ.get("VECTOR_TEST_OTEL_URL")
OUT = os.environ.get("VECTOR_TEST_OTEL_OUT")

needs_collector = pytest.mark.skipif(
    not (URL and OUT), reason="set VECTOR_TEST_OTEL_URL and VECTOR_TEST_OTEL_OUT to run the collector proof")


def _record(route: str) -> dict:
    return {
        "id": 0x1122334455667788, "sequence": 1, "route": route, "status": 200,
        "outcome": "completed", "duration_ns": 5_000_000, "tenant": 7, "memory_bytes": None,
        "in_flight": 1,
        "spans": [{"id": 3, "parent": None, "kind": "database", "start_ns": 1_000_000, "duration_ns": 2_000_000}],
        "events": [{"parent": 3, "kind": "slow_query", "at_ns": 1_500_000}],
    }


def _collected(marker: str, timeout: float = 30.0) -> list[dict]:
    """Lines the collector's file exporter wrote that mention the marker, once they appear."""
    deadline = time.monotonic() + timeout
    while True:
        path = Path(OUT)
        lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        found = [json.loads(line) for line in lines if marker in line]
        if found or time.monotonic() > deadline:
            return found
        time.sleep(0.5)


def _spans_named(items: list[dict], marker: str) -> list[dict]:
    """Every span of the traces whose root span carries the marker as its http.route."""
    everything = [s for item in items for resource in item.get("resourceSpans", [])
                  for scope in resource.get("scopeSpans", []) for s in scope.get("spans", [])]
    traces = {s["traceId"] for s in everything
              if any(a["value"].get("stringValue") == marker for a in s.get("attributes", []))}
    return [s for s in everything if s["traceId"] in traces]


def _metric_names(items: list[dict]) -> set[str]:
    names = set()
    for item in items:
        for resource in item.get("resourceMetrics", []):
            for scope in resource.get("scopeMetrics", []):
                names.update(m["name"] for m in scope.get("metrics", []))
    return names


@needs_collector
@pytest.mark.parametrize("encoding", ["json", "protobuf"])
def test_collector_receives_spans_and_metrics_intact(encoding):
    if encoding == "protobuf":
        pytest.importorskip("opentelemetry.proto", reason="protobuf export needs the otel extra")
    marker = f"/p55/{encoding}-{uuid.uuid4().hex[:12]}"
    metric = f"vector_p55_{encoding}_{uuid.uuid4().hex[:8]}"
    record = _record(marker)
    exporter = Exporter(URL, service="p55-proof", insecure=True, allow_private=True, encoding=encoding,
                        timeout=10.0)
    context = trace_context.parse("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01")
    now = time.time_ns()
    expected = trace_spans(record, now_ns=now, context=context)

    async def send():
        assert exporter.offer_trace(record, context)
        assert exporter.offer_metrics([Sample(metric, "gauge", "P55 proof gauge.", 3.0)])
        return await exporter.flush()

    sent = asyncio.run(asyncio.wait_for(send(), 30), loop_factory=selector_loop_factory())
    assert sent == 2, exporter.stats
    assert exporter.stats["failed"] == 0

    items = _collected(marker)
    spans = _spans_named(items, marker)
    assert len(spans) == len(expected), [s.get("name") for s in spans]
    got = {(s["traceId"], s["spanId"], s["name"]) for s in spans}
    want_ids = {(s["traceId"], s["spanId"], s["name"]) for s in expected}
    assert got == want_ids
    root = next(s for s in spans if s["name"] == marker)
    assert {a["key"] for a in root["attributes"]} >= {"vector.outcome", "http.route"}

    deadline = time.monotonic() + 30
    while metric not in _metric_names(_collected(metric)) and time.monotonic() < deadline:
        time.sleep(0.5)
    assert metric in _metric_names(_collected(metric))
