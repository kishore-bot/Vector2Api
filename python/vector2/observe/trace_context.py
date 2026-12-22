"""W3C traceparent parsing, formatting and propagation.

Spec: W3C Recommendation "Trace Context", Level 1 (23 November 2021), the
`traceparent` header only. `tracestate` is not handled here.

Inbound headers are read with `from_headers`. Outbound calls made by
`vector2.web.client.Client` get a child traceparent through `inject` when a
context is active (see `use`). Pulse does not read request headers yet, so
inbound propagation into Pulse is not wired.
"""

import re
import secrets
from collections.abc import Iterator, Mapping, MutableMapping
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass

HEADER = "traceparent"
_PATTERN = re.compile(r"([0-9a-f]{2})-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})(-.*)?")
_MAX_LENGTH = 512
_ZERO_TRACE = "0" * 32
_ZERO_SPAN = "0" * 16
_current: ContextVar["TraceContext | None"] = ContextVar("vector2_traceparent", default=None)


@dataclass(frozen=True, slots=True)
class TraceContext:
    """One position in a trace: the trace ID, the span ID and the flags byte."""

    trace_id: str
    span_id: str
    flags: int = 1

    def header(self) -> str:
        """The header value, always in version 00 form."""
        return f"00-{self.trace_id}-{self.span_id}-{self.flags:02x}"


def parse(value: object) -> TraceContext | None:
    """Return the context, or None when the value is not a valid traceparent."""
    if not isinstance(value, str) or len(value) > _MAX_LENGTH:
        return None
    match = _PATTERN.fullmatch(value.strip(" \t"))
    if match is None:
        return None
    version, trace_id, span_id, flags, rest = match.groups()
    if version == "ff" or (version == "00" and rest):
        return None
    if trace_id == _ZERO_TRACE or span_id == _ZERO_SPAN:
        return None
    return TraceContext(trace_id, span_id, int(flags, 16))


def new() -> TraceContext:
    """Start a new trace with a random trace ID and span ID."""
    trace_id = secrets.token_hex(16)
    while trace_id == _ZERO_TRACE:
        trace_id = secrets.token_hex(16)
    span_id = secrets.token_hex(8)
    while span_id == _ZERO_SPAN:
        span_id = secrets.token_hex(8)
    return TraceContext(trace_id, span_id, 1)


def child(parent: TraceContext) -> TraceContext:
    """Keep the trace ID and start a new span under the parent."""
    span_id = secrets.token_hex(8)
    while span_id == _ZERO_SPAN:
        span_id = secrets.token_hex(8)
    return TraceContext(parent.trace_id, span_id, parent.flags)


def from_headers(headers: Mapping[str, str]) -> TraceContext | None:
    """Read the traceparent header, ignoring case. Two such headers are refused."""
    found = [value for name, value in headers.items() if name.lower() == HEADER]
    if len(found) != 1:
        return None
    return parse(found[0])


def current() -> TraceContext | None:
    """The context active in this task, if any."""
    return _current.get()


@contextmanager
def use(context: TraceContext | None) -> Iterator[None]:
    """Make the context active for the calls inside the block."""
    token = _current.set(context)
    try:
        yield
    finally:
        _current.reset(token)


def inject(headers: MutableMapping[str, str]) -> None:
    """Add a child traceparent for an outbound call. Does nothing without an
    active context, and never replaces a traceparent the caller set."""
    context = _current.get()
    if context is None or any(name.lower() == HEADER for name in headers):
        return
    headers[HEADER] = child(context).header()
