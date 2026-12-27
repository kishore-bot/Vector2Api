"""Errors. A `VectorError` raised in a handler becomes the response."""

import dataclasses
import re

from vector2._engine import StartupError

__all__ = [
    "Conflict", "DeadlineExceeded", "Forbidden", "Invalid", "KeyReused", "NotFound", "Problem", "RateLimited", "SessionClosed",
    "StartupError", "TooLarge", "Unauthorized", "Unavailable", "Uncertain", "VectorError",
]

# The engine writes these itself: they say where the answer ends, how the
# connection goes on, and who is logged in.
_OWNED = frozenset((
    "connection", "content-encoding", "content-length", "content-type", "cookie", "date", "host", "keep-alive",
    "proxy-authenticate", "proxy-connection", "set-cookie", "te", "trailer", "transfer-encoding", "upgrade",
))
_NAME = re.compile(r"[!#$%&'*+\-.^_`|~0-9A-Za-z]{1,64}")
_VALUE = re.compile(r"(?:[!-~](?:[ \t!-~]{0,4094}[!-~])?)?")

# The statuses that belong to the codes of the engine.
_CODES = {
    "E_BAD_REQUEST": 400, "E_UNAUTHORIZED": 401, "E_FORBIDDEN": 403, "E_NOT_FOUND": 404, "E_METHOD": 405, "E_TIMEOUT": 408,
    "E_CONFLICT": 409, "E_TOO_LARGE": 413, "E_MEDIA_TYPE": 415, "E_VALIDATION": 422, "E_IDEMPOTENCY_KEY": 422,
    "E_RATE_LIMIT": 429, "E_SESSION_CLOSED": 499, "E_INTERNAL": 500, "E_UNCERTAIN": 502, "E_OVERLOAD": 503,
    "E_UNAVAILABLE": 503, "E_POOL_TIMEOUT": 503, "E_DATABASE_DOWN": 503, "E_ROLES_UNKNOWN": 503, "E_DEADLINE": 504,
}


@dataclasses.dataclass(frozen=True, slots=True)
class Problem:
    """One entry of `fields`: a value that was refused."""

    place: str
    """`body`, `path`, `query` or `header`; `in` in the answer."""
    field: str
    rule: str
    """A short fixed name, such as `min_length`."""
    message: str
    limit: int | float | None = None


class VectorError(Exception):
    """An error whose message the client may see.

    `headers` go with the answer. `details` is a dataclass of your own: it stands
    in the answer as the object `details`.
    """

    status = 500
    code = "E_INTERNAL"
    headers = None
    details = None

    def __init__(self, *args, headers=None, details=None):
        super().__init__(*args)
        if headers is not None:
            self.headers = headers
        if details is not None:
            self.details = details
        for name, value in (self.headers or {}).items():
            _check_header(name, value)
        if self.details is not None and (isinstance(self.details, type) or not dataclasses.is_dataclass(self.details)):
            raise TypeError(f"details is an object of a dataclass, not {type(self.details).__name__}")


class Invalid(VectorError):
    """A value in the request breaks a rule."""

    status = 422
    code = "E_VALIDATION"
    fields: tuple[Problem, ...] = ()

    def __init__(self, *args, fields=(), **rest):
        super().__init__(*args, **rest)
        if fields:
            self.fields = tuple(fields)


class Forbidden(VectorError):
    """The caller may not do this."""

    status = 403
    code = "E_FORBIDDEN"


class NotFound(VectorError):
    """The thing asked for does not exist."""

    status = 404
    code = "E_NOT_FOUND"


class Conflict(VectorError):
    """The request clashes with the current state."""

    status = 409
    code = "E_CONFLICT"


class KeyReused(VectorError):
    """This `Idempotency-Key` belongs to another request."""

    status = 422
    code = "E_IDEMPOTENCY_KEY"


class Unavailable(VectorError):
    """An outside service does not work at the moment."""

    status = 503
    code = "E_UNAVAILABLE"


class DeadlineExceeded(VectorError):
    """The work took too long. It may have been done in part."""

    status = 504
    code = "E_DEADLINE"


class Uncertain(VectorError):
    """Nobody knows whether it was done: the answer never came. Check before you do it again."""

    status = 502
    code = "E_UNCERTAIN"


class TooLarge(VectorError):
    """The body or the file is bigger than the limit."""

    status = 413
    code = "E_TOO_LARGE"


class Unauthorized(VectorError):
    """The caller sent no valid token."""

    status = 401
    code = "E_UNAUTHORIZED"


class RateLimited(VectorError):
    """The caller sends too many requests. Try again later."""

    status = 429
    code = "E_RATE_LIMIT"


class SessionClosed(VectorError):
    """The session is over: the client left, or it was closed. A handler may let
    it escape, which is a normal end."""

    status = 499
    code = "E_SESSION_CLOSED"


def _check_header(name, value):
    if not isinstance(name, str) or not isinstance(value, str):
        raise TypeError("the name and the value of a header are str")
    if not _NAME.fullmatch(name) or not _VALUE.fullmatch(value):
        raise ValueError(f"the header {name[:64]!r} has a character that a header may not have")
    if name.lower() in _OWNED or name.lower().startswith("sec-"):
        raise ValueError(f"the engine sets the header {name} itself. Leave it out.")


def _check_classes():
    """Refuses, at the start, an error class that would answer wrongly."""
    seen, left = set(), [VectorError]
    while left:
        found = left.pop()
        if found in seen:
            continue
        seen.add(found)
        left += found.__subclasses__()
        name = f"{found.__module__}.{found.__qualname__}"
        status, code = found.status, found.code
        if not isinstance(status, int) or not 400 <= status <= 599:
            raise StartupError(f"{name}: status is a number from 400 to 599, not {status!r}")
        if not isinstance(code, str) or not re.fullmatch(r"E_[A-Z0-9_]{1,62}", code):
            raise StartupError(f"{name}: code is E_ and then capitals, digits or _, not {code!r}")
        if _CODES.get(code, status) != status:
            raise StartupError(
                f"{name}: {code} is a code of the engine and goes with status {_CODES[code]}, not {status}. "
                "Give the class its own code."
            )
