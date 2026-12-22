"""What a route may return and read beyond its arguments.

`Reply` sets the status, the headers and the body of one response. Return it
from a `@raw` route, or from any route that has middleware or web settings, and
the engine sends it as it is. A plain value still becomes JSON, as before.

`Request` is the request as a raw route gets it: method, path, query string,
header pairs and the body bytes. `current_request()` gives the same request to
any route while web settings such as CORS are on.

Header checks run here, so a mistake fails at the handler with its name in the
message. The engine checks again in Rust and is the authority.
"""

import contextvars
import re
from collections.abc import AsyncIterable, Iterable
from dataclasses import dataclass, replace
from typing import Any

from vector2.core.errors import Invalid

# Set by the engine, or by the connection. A handler may not set them.
ENGINE_HEADERS = frozenset({
    "connection", "keep-alive", "proxy-connection", "transfer-encoding",
    "upgrade", "te", "trailer",
})
_TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")


def checked_header(name: str, value: str) -> tuple[str, str]:
    """A header name in lower case and its value, or an Invalid that says why."""
    if not isinstance(name, str) or not _TOKEN.fullmatch(name):
        raise Invalid(f"the header name {name!r} is not valid. Use letters, digits and hyphens")
    lower = name.lower()
    if lower in ENGINE_HEADERS:
        raise Invalid(f"the header {lower} is set by the engine. A handler cannot set it")
    if not isinstance(value, str) or any((ord(c) < 32 and c != "\t") or ord(c) == 127 for c in value):
        raise Invalid(f"the value of header {lower} has a control character or a line break")
    return lower, value


@dataclass(frozen=True, slots=True)
class Reply:
    """One response. `body` is raw bytes. With `body=None`, `value` is encoded as JSON.

    Use `Reply.json(value)` for JSON. `Reply(status=204)` is an empty answer.
    """

    status: int = 200
    headers: tuple[tuple[str, str], ...] = ()
    body: bytes | AsyncIterable[bytes] | None = b""
    value: Any = None

    def __post_init__(self) -> None:
        if not isinstance(self.status, int) or isinstance(self.status, bool) or not 200 <= self.status <= 599:
            raise Invalid(f"a Reply status must be from 200 to 599, not {self.status!r}")
        pairs = tuple(checked_header(name, value) for name, value in self.headers)
        object.__setattr__(self, "headers", pairs)
        if self.body is not None and not isinstance(self.body, bytes) and not hasattr(self.body, "__aiter__"):
            raise Invalid("a Reply body must be bytes or an async iterable of bytes. Use Reply.json(value) for a value")
        if self.status in (204, 304) and self.body:
            raise Invalid(f"a {self.status} Reply has no body")

    @classmethod
    def json(cls, value: Any, *, status: int = 200, headers: Iterable[tuple[str, str]] = ()) -> "Reply":
        """A JSON answer made from `value`, the same encoding as a plain return."""
        return cls(status, tuple(headers), None, value)

    @classmethod
    def of(cls, value: Any) -> "Reply":
        """`value` if it is a Reply, otherwise its JSON."""
        return value if isinstance(value, cls) else cls.json(value)

    def with_header(self, name: str, value: str) -> "Reply":
        """A copy with one more header. Later values do not replace earlier ones."""
        return replace(self, headers=(*self.headers, checked_header(name, value)))

    def header(self, name: str) -> str | None:
        """The first value of a header, by name in any case."""
        wanted = name.lower()
        return next((value for key, value in self.headers if key == wanted), None)


@dataclass(frozen=True, slots=True)
class Request:
    """The request. `headers` are raw `(name, value)` byte pairs, names in lower case."""

    method: str
    path: str
    query: str
    headers: tuple[tuple[bytes, bytes], ...]
    body: bytes
    caller: Any = None
    # The decoded `{name}` and `{name:*}` values of the route, in order. A catch-all is one value.
    params: tuple[str, ...] = ()

    @classmethod
    def from_parts(cls, parts: tuple, caller: Any = None) -> "Request":
        """Made from the tuple the engine passes: (method, path, query, headers, body, params).
        Without `params` (a request made by hand or by another transport) the route has none."""
        method, path, query, headers, body, *rest = parts
        params = tuple(rest[0]) if rest else ()
        return cls(method, path, query, headers, body, caller, params)

    def header(self, name: str) -> str | None:
        """The first value of a header as text, by name in any case."""
        wanted = name.lower().encode("ascii")
        for key, value in self.headers:
            if key == wanted:
                return value.decode("latin-1")
        return None


_REQUEST: contextvars.ContextVar[Request | None] = contextvars.ContextVar("vector2_request", default=None)


def current_request() -> Request | None:
    """The request of the call that is running, when web settings are on. Otherwise None."""
    return _REQUEST.get()


def set_request(request: Request | None) -> None:
    """Sets the request of the running call. The engine runs each call in its own context."""
    _REQUEST.set(request)


def answer_hint(hint: Any) -> Any:
    """The type that the docs show for a route's answer. A Reply sets its own body,
    so its type is shown as Any."""
    return Any if hint is Reply else hint


def as_reply(value: Any) -> Reply:
    """A raw route's answer as a Reply. A WebDAV or upload `Reply` from vector2.files
    is converted by its shape, so core does not import files."""
    if isinstance(value, Reply):
        return value
    cls = type(value)
    if cls.__qualname__ == "Reply" and cls.__module__ == "vector2.files.http":
        return Reply(value.status, tuple(value.headers.items()), value.body)
    return Reply.json(value)


async def pump(body: AsyncIterable[bytes], sink: Any) -> None:
    """Sends each chunk of a streamed body to `sink`, the engine's sink for it.

    The sink waits when the client is slow, so the producer runs only as fast as
    the network takes bytes. When the client leaves, the task running this is
    cancelled: the error goes into the producer, and the body is closed here, so
    its `finally` blocks run. The engine calls this; a handler does not.
    """
    try:
        async for chunk in body:
            if not isinstance(chunk, (bytes, bytearray, memoryview)):
                raise TypeError(f"a streamed body yields bytes, not {type(chunk).__name__}")
            if not chunk:
                continue
            room = sink.send(chunk if type(chunk) is bytes else bytes(chunk))
            if room is not None:
                await room
    finally:
        close = getattr(body, "aclose", None)
        if close is not None:
            await close()
