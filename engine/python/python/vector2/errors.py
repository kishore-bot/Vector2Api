"""Errors. A `VectorError` raised in a handler becomes the response."""

import dataclasses

from vector2._engine import StartupError, error_extras

__all__ = [
    "Conflict", "DeadlineExceeded", "Forbidden", "Invalid", "KeyReused", "NotFound", "Problem", "RateLimited", "SessionClosed", "SessionFull",
    "StartupError", "TooLarge", "Unauthorized", "Unavailable", "Uncertain", "VectorError",
]


# `(status:code:class, text)` of a `check(...)` with an error class of the app, and the
# error that was written there. Filled at the start.
_CHECKED: dict = {}


def _again(code: str, message: str) -> "VectorError":
    """A new error like the one that was written in a `check`. Its `__init__` does
    not run again: it may take other words than the message."""
    written = _CHECKED[code, message]
    made = BaseException.__new__(type(written))
    made.args = written.args
    made.__dict__.update(written.__dict__)
    return made


@dataclasses.dataclass(frozen=True, slots=True)
class Problem:
    """One entry of `fields`: a value that was refused."""

    place: str
    """`body`, `path`, `query`, `header`, `cookie` or `form`; `in` in the answer."""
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
        # Checked in Rust: what could not be sent is refused here.
        error_extras(self, headers, details)


class _Fields:
    """An error that names the values it is about. The database names fields of the
    model; `place` is empty until a route has given them the names the client sent."""

    fields: tuple[Problem, ...] = ()

    def __init__(self, *args, fields=(), **rest):
        super().__init__(*args, **rest)
        self.fields = tuple(fields) or self.fields


class Invalid(_Fields, VectorError):
    """A value in the request breaks a rule."""

    status = 422
    code = "E_VALIDATION"


class Forbidden(VectorError):
    """The caller may not do this."""

    status = 403
    code = "E_FORBIDDEN"


class NotFound(_Fields, VectorError):
    """The thing asked for does not exist."""

    status = 404
    code = "E_NOT_FOUND"


class Conflict(_Fields, VectorError):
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


class SessionFull(VectorError, ValueError):
    """A `CookieSession` has no room for what `save` was given. The cookie keeps
    what it had."""

    status = 422
    code = "E_SESSION_FULL"


class SessionClosed(VectorError):
    """The session is over: the client left, or it was closed. A handler may let
    it escape, which is a normal end."""

    status = 499
    code = "E_SESSION_CLOSED"

