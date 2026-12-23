"""OTLP/HTTP protobuf export: a local fake collector decodes the bodies with opentelemetry-proto.

The fake collector is a real HTTP server on 127.0.0.1. It keeps each POST (path, Content-Type,
body) and the test decodes the body with the official generated messages, so the check does
not depend on our own encoder. The optional otelcol test runs a real collector and skips when
no `otelcol-contrib` binary is on PATH (its file exporter is in the contrib build).
"""

import asyncio
import importlib.util
import shutil
import socket
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from vector2.core.errors import StartupError
from vector2.observe import trace_context
from vector2.observe.otel import Exporter
from vector2.web.metrics import Sample
from test_otel import GOOD, _record
from vector2.core.osfs import selector_loop_factory

TRACE_ID = "4bf92f3577b34da6a3ce929d0e0e4736"
PROTO_TRACES = "opentelemetry.proto.collector.trace.v1.trace_service_pb2"
PROTO_METRICS = "opentelemetry.proto.collector.metrics.v1.metrics_service_pb2"


def _installed(name: str) -> bool:
    try:
        return importlib.util.find_spec(name) is not None
    except ModuleNotFoundError:
        return False


needs_otel = pytest.mark.skipif(not _installed("opentelemetry.proto"), reason="the otel extra is not installed")


class FakeCollector:
    """A local OTLP/HTTP receiver. `posts` holds (path, content type, body) for each POST."""

    def __init__(self):
        self.posts: list[tuple[str, str, bytes]] = []
        collector = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("content-length", "0"))
                collector.posts.append((self.path, self.headers.get("content-type", ""), self.rfile.read(length)))
                self.send_response(200)
                self.send_header("content-length", "0")
                self.end_headers()

            def log_message(self, format, *args):
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self._server.shutdown()
        self._server.server_close()


def _exporter(port: int, **options) -> Exporter:
    return Exporter(f"http://127.0.0.1:{port}", service="shop", insecure=True, allow_private=True,
                    encoding="protobuf", **options)


@needs_otel
def test_protobuf_traces_decode_with_the_official_messages():
    from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest

    with FakeCollector() as collector:
        exporter = _exporter(collector.port)
        assert exporter.offer_trace(_record(), trace_context.parse(GOOD))
        assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 1
        assert exporter.stats["exported"] == 1

    path, media, body = collector.posts[0]
    assert path == "/v1/traces"
    assert media == "application/x-protobuf"
    request = ExportTraceServiceRequest.FromString(body)
    resource = request.resource_spans[0]
    assert {a.key: a.value.string_value for a in resource.resource.attributes} == {"service.name": "shop"}
    root, child = resource.scope_spans[0].spans
    assert root.name == "/items/{item}"
    assert root.kind == 2  # server
    assert root.trace_id.hex() == TRACE_ID
    assert root.parent_span_id.hex() == "00f067aa0ba902b7"  # the inbound caller's span
    attributes = {a.key: a.value for a in root.attributes}
    assert attributes["http.route"].string_value == "/items/{item}"
    assert attributes["http.response.status_code"].int_value == 200
    assert attributes["vector.outcome"].string_value == "completed"
    assert child.name == "database"
    assert child.trace_id == root.trace_id
    assert child.parent_span_id == root.span_id
    assert [event.name for event in child.events] == ["slow_query"]


@needs_otel
def test_protobuf_metrics_keep_counters_monotonic_and_gauges_as_gauges():
    from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import ExportMetricsServiceRequest

    samples = [
        Sample("requests_total", "counter", "Requests.", 7.0, {"route": "/a"}),
        Sample("queue_depth", "gauge", "Queued items.", 3.0),
    ]
    with FakeCollector() as collector:
        exporter = _exporter(collector.port)
        assert exporter.offer_metrics(samples)
        assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 2
    path, media, body = collector.posts[0]
    assert path == "/v1/metrics" and media == "application/x-protobuf"
    metrics = {m.name: m for m in ExportMetricsServiceRequest.FromString(body).resource_metrics[0]
               .scope_metrics[0].metrics}
    assert metrics["requests_total"].WhichOneof("data") == "sum"
    assert metrics["requests_total"].sum.is_monotonic
    assert metrics["requests_total"].sum.data_points[0].as_double == 7.0
    assert metrics["queue_depth"].WhichOneof("data") == "gauge"


def test_json_is_still_the_default_encoding():
    with FakeCollector() as collector:
        exporter = Exporter(f"http://127.0.0.1:{collector.port}", service="shop", insecure=True,
                            allow_private=True)
        assert exporter.offer_trace(_record())
        asyncio.run(exporter.flush(), loop_factory=selector_loop_factory())
    assert collector.posts[0][1] == "application/json"
    assert b'"resourceSpans"' in collector.posts[0][2]


def test_unknown_encoding_is_refused_at_startup():
    with pytest.raises(StartupError, match="encoding"):
        Exporter("http://127.0.0.1:4318", service="shop", insecure=True, encoding="xml")


def test_missing_extra_is_refused_at_startup(monkeypatch):
    monkeypatch.setitem(sys.modules, PROTO_TRACES, None)
    monkeypatch.setitem(sys.modules, PROTO_METRICS, None)
    with pytest.raises(StartupError, match="otel extra"):
        Exporter("http://127.0.0.1:4318", service="shop", insecure=True, encoding="protobuf")


@needs_otel
def test_a_body_that_breaks_the_schema_counts_as_failed(monkeypatch):
    from vector2.observe import otel

    def broken(body, signal):
        raise ValueError("the OTLP body does not match the protobuf schema: forced")

    monkeypatch.setattr(otel, "otlp_protobuf", broken)
    with FakeCollector() as collector:
        exporter = _exporter(collector.port)
        exporter.offer_trace(_record())
        assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 0
    assert exporter.stats["failed"] == 1 and collector.posts == []


def _free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@pytest.mark.skipif(shutil.which("otelcol-contrib") is None, reason="otelcol-contrib is not installed")
def test_a_real_otelcol_receives_protobuf_traces(tmp_path):
    binary = shutil.which("otelcol-contrib")
    port, out = _free_port(), tmp_path / "out.json"
    config = tmp_path / "otelcol.yaml"
    config.write_text(
        "receivers:\n"
        "  otlp:\n"
        "    protocols:\n"
        f"      http:\n        endpoint: 127.0.0.1:{port}\n"
        "exporters:\n"
        f"  file:\n    path: {out.as_posix()}\n"
        "service:\n"
        "  pipelines:\n"
        "    traces:\n      receivers: [otlp]\n      exporters: [file]\n",
        encoding="utf-8",
    )
    process = subprocess.Popen([binary, "--config", str(config)], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 30
        while True:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
                break
            except OSError:
                if time.monotonic() > deadline or process.poll() is not None:
                    pytest.fail("otelcol-contrib did not open its OTLP port")
                time.sleep(0.2)
        exporter = Exporter(f"http://127.0.0.1:{port}", service="shop", insecure=True, allow_private=True,
                            encoding="protobuf")
        assert exporter.offer_trace(_record(), trace_context.parse(GOOD))
        assert asyncio.run(exporter.flush(), loop_factory=selector_loop_factory()) == 1
        deadline = time.monotonic() + 15
        while not (out.exists() and "/items/{item}" in out.read_text(encoding="utf-8")):
            if time.monotonic() > deadline:
                pytest.fail("the span did not reach the file exporter")
            time.sleep(0.2)
        assert TRACE_ID in out.read_text(encoding="utf-8")
    finally:
        process.terminate()
        process.wait(timeout=10)
