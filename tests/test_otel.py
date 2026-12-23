"""OpenTelemetry: W3C traceparent rules, OTLP JSON bodies, and drop-not-block export."""

import asyncio
import json
import socket
import time

import pytest

from vector2.core.errors import StartupError
from vector2.observe import trace_context
from vector2.observe.otel import Exporter, otlp_metrics, otlp_traces, trace_spans
from vector2.web.client import Client, Response
from vector2.web.metrics import Sample
from vector2.core.osfs import selector_loop_factory

GOOD = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"


def _resolve(host, port, type=None):
    return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("93.184.216.34", port))]


class Collector:
    """A transport that records bodies. `delay` makes it slow, `error` makes it fail."""

    def __init__(self, *, status=200, delay=0.0, error=None):
        self.status = status
        self.delay = delay
        self.error = error
        self.paths = []
        self.bodies = []

    def __call__(self, target, method, headers, body, timeout, max_bytes):
        if self.delay:
            time.sleep(self.delay)
        if self.error is not None:
            raise self.error
        self.paths.append(target.path)
        self.bodies.append(json.loads(body))
        return Response(self.status, {}, b"{}")


def _client(collector):
    return Client(transport=collector, resolve=_resolve, retries=0, max_redirects=0)


def _record(**changes):
    record = {
        "id": 0x1122334455667788, "sequence": 1, "route": "/items/{item}", "status": 200,
        "outcome": "completed", "duration_ns": 5_000_000, "tenant": 7, "memory_bytes": None,
        "in_flight": 1,
        "spans": [{"id": 3, "parent": None, "kind": "database", "start_ns": 1_000_000, "duration_ns": 2_000_000}],
        "events": [{"parent": 3, "kind": "slow_query", "at_ns": 1_500_000}],
    }
    record.update(changes)
    return record


def test_parse_accepts_the_version_00_form_and_rejects_bad_values():
    context = trace_context.parse(GOOD)
    assert context.trace_id == "4bf92f3577b34da6a3ce929d0e0e4736"
    assert context.span_id == "00f067aa0ba902b7"
    assert context.flags == 1
    assert context.header() == GOOD
    for bad in (
        None, 5, "", "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
        "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
        "00-4bf92f3577b34da6a3ce929d0e0e47-00f067aa0ba902b7-01",
    ):
        assert trace_context.parse(bad) is None


def test_future_versions_may_carry_extra_fields():
    assert trace_context.parse(GOOD.replace("00-", "01-", 1) + "-more") is not None


def test_from_headers_ignores_case_and_refuses_duplicates():
    assert trace_context.from_headers({"Traceparent": GOOD}).span_id == "00f067aa0ba902b7"
    assert trace_context.from_headers({"traceparent": GOOD, "TRACEPARENT": GOOD}) is None
    assert trace_context.from_headers({}) is None


def test_inject_adds_a_child_only_inside_an_active_trace():
    headers = {}
    trace_context.inject(headers)
    assert headers == {}
    with trace_context.use(trace_context.parse(GOOD)):
        headers = {}
        trace_context.inject(headers)
        kept = {"traceparent": GOOD}
        trace_context.inject(kept)
    sent = trace_context.parse(headers["traceparent"])
    assert sent.trace_id == "4bf92f3577b34da6a3ce929d0e0e4736"
    assert sent.span_id != "00f067aa0ba902b7"
    assert kept == {"traceparent": GOOD}
    assert trace_context.current() is None


def test_the_outbound_client_sends_traceparent():
    collector_headers = []

    def transport(target, method, headers, body, timeout, max_bytes):
        collector_headers.append(dict(headers))
        return Response(200, {}, b"")

    client = Client(transport=transport, resolve=_resolve, retries=0)

    async def call():
        with trace_context.use(trace_context.parse(GOOD)):
            await client.request("GET", "https://api.example.test/x")

    asyncio.run(call(), loop_factory=selector_loop_factory())
    assert trace_context.parse(collector_headers[0]["traceparent"]).trace_id == "4bf92f3577b34da6a3ce929d0e0e4736"


def test_trace_spans_map_the_pulse_record():
    spans = trace_spans(_record(outcome="error", status=500), now_ns=10_000_000_000)
    root, child = spans
    assert len(root["traceId"]) == 32 and len(root["spanId"]) == 16
    assert root["kind"] == 2
    assert root["status"]["code"] == 2
    assert root["endTimeUnixNano"] == str(10_000_000_000)
    assert child["parentSpanId"] == root["spanId"]
    assert child["traceId"] == root["traceId"]
    assert child["events"][0]["name"] == "slow_query"


def test_trace_spans_continue_an_inbound_context():
    context = trace_context.parse(GOOD)
    root = trace_spans(_record(), now_ns=10_000_000_000, context=context)[0]
    assert root["traceId"] == context.trace_id
    assert root["parentSpanId"] == context.span_id


def test_otlp_metrics_keep_counters_monotonic_and_gauges_as_gauges():
    samples = [
        Sample("vector_requests_served_total", "counter", "Requests answered.", 4.0),
        Sample("vector_requests_in_flight", "gauge", "Requests running now.", 2.0, {"pool": "db"}),
    ]
    body = otlp_metrics(samples, service="shop", now_ns=1)
    by_name = {metric["name"]: metric for metric in body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]}
    assert by_name["vector_requests_served_total"]["sum"]["isMonotonic"] is True
    assert by_name["vector_requests_served_total"]["sum"]["aggregationTemporality"] == 2
    assert "gauge" in by_name["vector_requests_in_flight"]
    attributes = by_name["vector_requests_in_flight"]["gauge"]["dataPoints"][0]["attributes"]
    assert attributes == [{"key": "pool", "value": {"stringValue": "db"}}]


def test_otlp_traces_carry_the_service_name():
    body = otlp_traces([(_record(), None)], service="shop", now_ns=10)
    resource = body["resourceSpans"][0]["resource"]["attributes"]
    assert resource == [{"key": "service.name", "value": {"stringValue": "shop"}}]


def test_exporter_requires_https_unless_told_otherwise():
    with pytest.raises(StartupError):
        Exporter("http://collector.example.test", service="shop")
    Exporter("http://127.0.0.1:4318", service="shop", insecure=True, allow_private=True)
    with pytest.raises(StartupError):
        Exporter("https://collector.example.test", service="")
    with pytest.raises(StartupError):
        Exporter("https://collector.example.test", service="shop", queue_size=4, batch_size=8)


def test_full_queue_drops_and_never_waits():
    exporter = Exporter("https://collector.example.test", service="shop", queue_size=2, batch_size=2,
                        client=_client(Collector()))
    assert exporter.offer_trace(_record()) is True
    assert exporter.offer_trace(_record()) is True
    assert exporter.offer_trace(_record()) is False
    assert exporter.stats["dropped"] == 1
    assert exporter.stats["queued"] == 2


def test_slow_collector_does_not_block_the_offer_side():
    collector = Collector(delay=0.3)
    exporter = Exporter("https://collector.example.test", service="shop", queue_size=2, batch_size=1,
                        client=_client(collector))

    async def scenario():
        exporter.offer_trace(_record())
        sending = asyncio.create_task(exporter.flush())
        await asyncio.sleep(0.01)
        started = time.monotonic()
        accepted = [exporter.offer_trace(_record()) for _ in range(3)]
        elapsed = time.monotonic() - started
        await sending
        return accepted, elapsed

    accepted, elapsed = asyncio.run(scenario(), loop_factory=selector_loop_factory())
    assert elapsed < 0.1
    assert accepted == [True, True, False]
    assert exporter.stats["exported"] == 1


def test_flush_posts_traces_to_the_otlp_path():
    collector = Collector()
    exporter = Exporter("https://collector.example.test/base/", service="shop", client=_client(collector))
    exporter.offer_trace(_record())
    exporter.offer_metrics([Sample("vector_requests_in_flight", "gauge", "Running.", 1.0)])
    assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 2
    assert collector.paths == ["/base/v1/traces", "/base/v1/metrics"]
    assert exporter.stats == {"exported": 2, "dropped": 0, "failed": 0, "queued": 0}


def test_timeouts_and_refused_exports_count_as_failed_and_never_raise():
    exporter = Exporter("https://collector.example.test", service="shop",
                        client=_client(Collector(error=TimeoutError("slow"))))
    exporter.offer_trace(_record())
    assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 0
    assert exporter.stats["failed"] == 1

    exporter = Exporter("https://collector.example.test", service="shop", client=_client(Collector(status=503)))
    exporter.offer_trace(_record())
    assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 0
    assert exporter.stats["failed"] == 1


def test_run_drains_the_queue_on_stop():
    collector = Collector()
    exporter = Exporter("https://collector.example.test", service="shop", batch_size=1, interval=0.1,
                        client=_client(collector))
    for _ in range(3):
        exporter.offer_trace(_record())

    async def scenario():
        stop = asyncio.Event()
        stop.set()
        await exporter.run(stop)

    asyncio.run(scenario(), loop_factory=selector_loop_factory())
    assert exporter.stats["exported"] == 3
    assert exporter.stats["queued"] == 0
