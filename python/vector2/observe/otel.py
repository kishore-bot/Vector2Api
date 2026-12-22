"""OpenTelemetry export of Pulse traces and metrics over OTLP/HTTP.

Spec: OpenTelemetry Protocol (OTLP), HTTP transport (POST `/v1/traces` and
`/v1/metrics`). Two encodings, chosen with `Exporter(encoding=...)`:

- `json` (default): `application/json`. Field names follow the OTLP JSON mapping:
  camelCase, IDs as lowercase hex, 64-bit times as strings.
- `protobuf`: `application/x-protobuf`, the binary messages of `opentelemetry-proto`.
  The body is built as the JSON mapping first, then the hex IDs become bytes and
  the dict is parsed into the generated message. It needs the `otel` extra.

The OTLP version is opentelemetry-proto 1.46.2, pinned in pyproject.toml.

Pulse records have no wall-clock start. Span times are anchored to the export
time minus the record duration, so they are approximate.

Drop, do not block: `offer_*` never waits. When the bounded queue is full the item
is counted as dropped. A slow or failing collector only costs the batch in flight.
"""

import asyncio
import base64
import json
import secrets
import time
from collections import deque
from collections.abc import Iterable, Mapping, Sequence
from urllib.parse import urlsplit

from vector2.core.errors import StartupError
from vector2.observe.trace_context import TraceContext
from vector2.web.client import Client, OutboundError
from vector2.web.metrics import Sample

SPAN_KIND_SERVER = 2
STATUS_UNSET = 0
STATUS_ERROR = 2
AGGREGATION_CUMULATIVE = 2
_ERROR_OUTCOMES = frozenset({"error", "deadline"})
_MASK64 = (1 << 64) - 1
_MASK128 = (1 << 128) - 1
ENCODINGS = ("json", "protobuf")
_CONTENT_TYPES = {"json": "application/json", "protobuf": "application/x-protobuf"}
_EXTRA = "Install the otel extra for protobuf export: pip install 'vector2api[otel]'"


def _messages() -> tuple:
    """The request classes of the OTLP protobuf package, or a StartupError when the extra is missing."""
    try:
        from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import ExportMetricsServiceRequest
        from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest
    except ImportError as error:
        raise StartupError(f"Protobuf OTLP export is not available. {_EXTRA}") from error
    return ExportTraceServiceRequest, ExportMetricsServiceRequest


def _binary_ids(body: dict) -> dict:
    """The OTLP JSON mapping sends IDs as hex. The protobuf JSON parser wants bytes as URL-safe base64."""
    for resource in body.get("resourceSpans", ()):
        for scope in resource["scopeSpans"]:
            for span in scope["spans"]:
                for key in ("traceId", "spanId", "parentSpanId"):
                    if key in span:
                        span[key] = base64.urlsafe_b64encode(bytes.fromhex(span[key])).decode("ascii")
    return body


def otlp_protobuf(body: dict, signal: str) -> bytes:
    """The binary message for an OTLP JSON body of `signal` ("traces" or "metrics")."""
    from google.protobuf.json_format import ParseDict

    trace_request, metric_request = _messages()
    if signal == "traces":
        message = trace_request()
        body = _binary_ids(body)
    else:
        message = metric_request()
    try:
        ParseDict(body, message)
    except Exception as error:  # the protobuf parser refused the shape of the body
        raise ValueError(f"the OTLP body does not match the protobuf schema: {error}") from error
    return message.SerializeToString()


def _attribute(key: str, value: object) -> dict:
    if isinstance(value, bool):
        typed = {"boolValue": value}
    elif isinstance(value, int):
        typed = {"intValue": str(value)}
    elif isinstance(value, float):
        typed = {"doubleValue": value}
    else:
        typed = {"stringValue": str(value)}
    return {"key": key, "value": typed}


def _hex(value: int, width: int) -> str:
    # An all-zero ID is invalid in OTLP and W3C, so map it to 1.
    text = f"{value & ((1 << (4 * width)) - 1):0{width}x}"
    return text if int(text, 16) else f"{1:0{width}x}"


def _span_id(record_id: int, local: int) -> str:
    return _hex(((record_id & _MASK64) << 16) | (local & 0xFFFF), 16)


def trace_spans(record: Mapping, now_ns: int, context: TraceContext | None = None) -> list[dict]:
    """Convert one Pulse record into OTLP spans. Pulse fields only; no payloads."""
    record_id = int(record["id"])
    duration = int(record["duration_ns"])
    start = now_ns - duration
    # Pulse IDs restart with each process, so a new trace gets a random ID.
    trace_id = context.trace_id if context is not None else secrets.token_hex(16)
    root_id = _hex(record_id, 16)
    root_attributes = [_attribute("vector.outcome", record["outcome"])]
    if record["route"] is not None:
        root_attributes.append(_attribute("http.route", record["route"]))
    if record["status"] is not None:
        root_attributes.append(_attribute("http.response.status_code", record["status"]))
    root = {
        "traceId": trace_id,
        "spanId": root_id,
        "name": record["route"] or "request",
        "kind": SPAN_KIND_SERVER,
        "startTimeUnixNano": str(start),
        "endTimeUnixNano": str(start + duration),
        "attributes": root_attributes,
        "status": {"code": STATUS_ERROR if record["outcome"] in _ERROR_OUTCOMES else STATUS_UNSET},
        "events": [],
    }
    if context is not None:
        root["parentSpanId"] = context.span_id
    spans = [root]
    by_local: dict[int, dict] = {}
    for item in record["spans"]:
        span_start = start + int(item["start_ns"])
        span = {
            "traceId": trace_id,
            "spanId": _span_id(record_id, int(item["id"])),
            "parentSpanId": root_id if item["parent"] is None else _span_id(record_id, int(item["parent"])),
            "name": item["kind"],
            "kind": 1,
            "startTimeUnixNano": str(span_start),
            "endTimeUnixNano": str(span_start + int(item["duration_ns"])),
            "attributes": [],
            "status": {"code": STATUS_UNSET},
            "events": [],
        }
        by_local[int(item["id"])] = span
        spans.append(span)
    for event in record["events"]:
        owner = by_local.get(int(event["parent"])) if event["parent"] is not None else None
        target = owner if owner is not None else root
        target["events"].append({
            "timeUnixNano": str(start + int(event["at_ns"])),
            "name": event["kind"],
            "attributes": [],
        })
    return spans


def otlp_traces(records: Iterable[tuple[Mapping, TraceContext | None]], *, service: str, now_ns: int) -> dict:
    """The body for POST /v1/traces."""
    spans = []
    for record, context in records:
        spans.extend(trace_spans(record, now_ns, context))
    return {"resourceSpans": [{
        "resource": {"attributes": [_attribute("service.name", service)]},
        "scopeSpans": [{"scope": {"name": "vector2"}, "spans": spans}],
    }]}


def otlp_metrics(samples: Sequence[Sample], *, service: str, now_ns: int) -> dict:
    """The body for POST /v1/metrics. Counters are cumulative sums, gauges are gauges.
    A name keeps the kind of its first sample; later samples with another kind are skipped."""
    grouped: dict[str, list[Sample]] = {}
    for sample in samples:
        grouped.setdefault(sample.name, []).append(sample)
    metrics = []
    for name, items in sorted(grouped.items()):
        kind = items[0].kind
        points = [{
            "attributes": [_attribute(key, value) for key, value in sorted(item.labels.items())],
            "timeUnixNano": str(now_ns),
            "asDouble": float(item.value),
        } for item in items if item.kind == kind]
        metric = {"name": name, "description": items[0].help}
        if kind == "counter":
            metric["sum"] = {"aggregationTemporality": AGGREGATION_CUMULATIVE, "isMonotonic": True,
                             "dataPoints": points}
        else:
            metric["gauge"] = {"dataPoints": points}
        metrics.append(metric)
    return {"resourceMetrics": [{
        "resource": {"attributes": [_attribute("service.name", service)]},
        "scopeMetrics": [{"scope": {"name": "vector2"}, "metrics": metrics}],
    }]}


class Exporter:
    """Batched OTLP/HTTP JSON export with one bounded queue and one sender task."""

    def __init__(self, endpoint: str, *, service: str, client: Client | None = None,
                 queue_size: int = 2048, batch_size: int = 256, interval: float = 5.0,
                 timeout: float = 5.0, allow_private: bool = False, insecure: bool = False,
                 encoding: str = "json"):
        parts = urlsplit(endpoint)
        if parts.scheme not in ("https", "http") or not parts.hostname or parts.query or parts.fragment \
                or parts.username or parts.password:
            raise StartupError("Use an https collector URL without credentials, query or fragment.")
        if parts.scheme == "http" and not insecure:
            raise StartupError("Use https for the OTLP collector, or set insecure=True for a local test collector.")
        if not isinstance(service, str) or not 1 <= len(service) <= 128:
            raise StartupError("Set the OTLP service name to 1 to 128 characters.")
        if not 1 <= queue_size <= 65536 or not 1 <= batch_size <= queue_size:
            raise StartupError("Set the queue to 1 to 65536 items, and the batch to at most the queue size.")
        if not 0.1 <= interval <= 300:
            raise StartupError("Set the export interval from 0.1 to 300 seconds.")
        if encoding not in ENCODINGS:
            raise StartupError(f"Set the OTLP encoding to one of {', '.join(ENCODINGS)}, not {encoding!r}.")
        if encoding == "protobuf":
            _messages()  # fails here, at startup, when the otel extra is missing
        self._encoding = encoding
        base = endpoint.rstrip("/")
        self._traces_url = f"{base}/v1/traces"
        self._metrics_url = f"{base}/v1/metrics"
        self._service = service
        self._queue_size = queue_size
        self._batch_size = batch_size
        self._interval = interval
        self._client = client or Client(timeout=timeout, retries=0, max_redirects=0,
                                        allow_private=allow_private)
        self._queue: deque[tuple[str, object, object]] = deque()
        self._counts = {"exported": 0, "dropped": 0, "failed": 0}

    @property
    def stats(self) -> dict[str, int]:
        """Counts of exported, dropped (queue full) and failed (export error) items."""
        return {**self._counts, "queued": len(self._queue)}

    def offer_trace(self, record: Mapping, context: TraceContext | None = None) -> bool:
        """Queue one Pulse record. Returns False and counts a drop when the queue is full."""
        return self._offer(("traces", record, context))

    def offer_metrics(self, samples: Sequence[Sample]) -> bool:
        """Queue one metrics sample set. Returns False and counts a drop when the queue is full."""
        return self._offer(("metrics", tuple(samples), None))

    def _offer(self, item: tuple[str, object, object]) -> bool:
        if len(self._queue) >= self._queue_size:
            self._counts["dropped"] += 1
            return False
        self._queue.append(item)
        return True

    async def flush(self) -> int:
        """Send up to one batch per signal. Returns the number of items sent."""
        batch = [self._queue.popleft() for _ in range(min(self._batch_size, len(self._queue)))]
        sent = 0
        traces = [(record, context) for kind, record, context in batch if kind == "traces"]
        if traces:
            body = otlp_traces(traces, service=self._service, now_ns=time.time_ns())
            sent += await self._send(self._traces_url, body, len(traces), "traces")
        for kind, samples, _ in batch:
            if kind == "metrics":
                body = otlp_metrics(samples, service=self._service, now_ns=time.time_ns())
                sent += await self._send(self._metrics_url, body, len(samples), "metrics")
        return sent

    def _encode(self, body: dict, signal: str) -> bytes:
        if self._encoding == "protobuf":
            return otlp_protobuf(body, signal)
        return json.dumps(body, separators=(",", ":"), allow_nan=False).encode("utf-8")

    async def _send(self, url: str, body: dict, count: int, signal: str) -> int:
        try:
            payload = self._encode(body, signal)
            reply = await self._client.request("POST", url,
                                               headers={"content-type": _CONTENT_TYPES[self._encoding]},
                                               body=payload)
        except (OutboundError, OSError, TimeoutError, ValueError):
            self._counts["failed"] += count
            return 0
        if not 200 <= reply.status < 300:
            self._counts["failed"] += count
            return 0
        self._counts["exported"] += count
        return count

    async def run(self, stop: asyncio.Event) -> None:
        """Send batches every `interval` seconds until `stop` is set, then drain the queue."""
        while not stop.is_set():
            try:
                await asyncio.wait_for(stop.wait(), self._interval)
            except TimeoutError:
                pass
            await self.flush()
        while self._queue:
            await self.flush()
