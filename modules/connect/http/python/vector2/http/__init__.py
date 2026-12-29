"""Typed calls to an HTTP service configured in vector.toml."""

import functools
from typing import ClassVar

from vector2 import _engine
from vector2.errors import Unavailable

__all__ = ["Http", "Refused"]


class Refused(Unavailable):
    """The other service answered, but not with yes. `answered` is its status, such as 404.
    Not caught, it is a 503 for the client. What the service wrote is not kept."""

    def __init__(self, answered: int) -> None:
        super().__init__(f"the other service answered {answered}")
        self.answered = answered


# One reader for each class of an answer, made at its first call.
_reader = functools.cache(_engine.TypedJson)


class Http:
    """Set `entry` on a subclass marked with `@provider` and inject it by type.

    The entry names an HTTP profile in vector.toml. The profile controls
    outbound addresses, time and size limits, retries, and authentication.
    """

    entry: ClassVar[str] = ""

    async def request[T](
        self, method: str, path: str, *, answer: type[T], body: object = None,
        idempotency_key: str | None = None,
    ) -> T:
        """Send a request and return the typed JSON answer. `body` is a dataclass, or JSON bytes."""
        sent = body if body is None or isinstance(body, bytes) else _engine.typed_json(body)
        entry = self.entry
        status, json = await _engine.module_ask("http.request/1", (entry, method, path, sent, idempotency_key), None, entry)
        if not 200 <= status < 300:
            raise Refused(status)
        try:
            return _reader(answer).read(json)
        except ValueError as error:
            raise Unavailable(f"the HTTP response does not match {answer.__name__}: {error}") from None

    async def get[T](self, path: str, *, answer: type[T]) -> T:
        """Read a path on the configured service."""
        return await self.request("GET", path, answer=answer)
