"""Request tracing with a fixed vocabulary and no application values."""

from asyncio import CancelledError
from contextlib import contextmanager, nullcontext
from contextvars import ContextVar

from vector2.core.errors import DeadlineExceeded

_trace = ContextVar("vector_pulse", default=None)
_parent = ContextVar("vector_pulse_parent", default=None)
_noop = nullcontext()


def mark(name: str) -> None:
    """Record a point in the current trace. The supplied label is discarded."""
    trace = _trace.get()
    if trace is not None:
        trace.mark(_parent.get())


class _Span:
    def __init__(self, span):
        self.span = span
        self.token = None

    def __enter__(self):
        if self.span.id is not None:
            self.token = _parent.set(self.span.id)

    def __exit__(self, *exc):
        if self.token is not None:
            _parent.reset(self.token)
        self.span.finish()


def _span(kind):
    trace = _trace.get()
    return None if trace is None else _Span(trace.span(kind, _parent.get()))


def _during(kind):
    return _span(kind) or _noop


def _link_trace(context):
    # A detached task can add spans to its initiator's trace without
    # inheriting that request's transaction, deadline or application state.
    if (trace := _trace.get()) is not None:
        context.run(_trace.set, trace)
        context.run(_parent.set, _parent.get())


def measure(kind: str):
    """Measure a file operation, lock wait or outside call without recording its inputs."""
    if kind not in ("file", "lock_wait", "outside"):
        raise ValueError("Use file, lock_wait or outside for a measured step")
    return _during(kind)


def _event(kind):
    trace = _trace.get()
    if trace is not None:
        trace.event(kind, _parent.get())


@contextmanager
def job_trace(pulse, name):
    """Record the declared job and its spans without payloads or error text."""
    if pulse is None:
        yield
        return
    record = pulse.start_job(name)
    trace = _trace.set(record.trace())
    parent = _parent.set(None)
    outcome = "completed"
    try:
        with _during("job"):
            yield
    except DeadlineExceeded:
        outcome = "deadline"
        raise
    except CancelledError:
        outcome = "cancelled"
        raise
    except BaseException:
        outcome = "error"
        raise
    finally:
        _parent.reset(parent)
        _trace.reset(trace)
        record.finish(outcome)
