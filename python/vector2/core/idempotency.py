"""The `Idempotency-Key` of a POST that runs outside a transaction. Set by the route, read by the handler."""

import contextlib
from collections.abc import Iterator
from contextvars import ContextVar

_current: ContextVar[tuple[str, str, str] | None] = ContextVar("vector2_route_key", default=None)


@contextlib.contextmanager
def route(key: tuple[str, str, str] | None) -> Iterator[None]:
    """Makes `key`, the header, the digest and the legacy digest of the request, visible while the handler runs."""
    token = _current.set(key)
    try:
        yield
    finally:
        _current.reset(token)


def client_key() -> str | None:
    """The client's `Idempotency-Key` for this request, or None when it sent none."""
    key = _current.get()
    return None if key is None else key[0]
