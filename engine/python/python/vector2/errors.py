"""Errors. A `VectorError` raised in a handler becomes the response."""

from vector2._engine import StartupError

__all__ = ["Conflict", "Forbidden", "Invalid", "NotFound", "StartupError", "Unavailable", "VectorError"]


class VectorError(Exception):
    """An error whose message the client may see."""

    status = 500
    code = "E_INTERNAL"


class Invalid(VectorError):
    """A value in the request breaks a rule."""

    status = 400
    code = "E_VALIDATION"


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


class Unavailable(VectorError):
    """An outside service does not work at the moment."""

    status = 503
    code = "E_UNAVAILABLE"
