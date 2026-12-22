"""Errors. A `VectorError` raised in a handler becomes the response."""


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
    """An outside service does not work at the moment. Raised by a `Breaker`."""

    status = 503
    code = "E_UNAVAILABLE"


class Overloaded(VectorError):
    """A bounded pool or queue is full."""

    status = 503
    code = "E_OVERLOAD"


class DeadlineExceeded(VectorError):
    """A `scope(deadline=...)` ran out of time."""

    status = 504
    code = "E_DEADLINE"


class ScopeError(ExceptionGroup):
    """More than one child of a scope failed. `exceptions` holds them all."""

    def derive(self, excs):
        return ScopeError(self.message, excs)


class BoundaryError(AttributeError):
    """A unit used something that is private to another unit."""


class DatabaseError(Exception):
    """A statement that the database refused. The client sees only error 500.

    `code` is the one of PostgreSQL, such as `23505`, and `constraint` the rule
    that was broken.
    """

    def __init__(self, message: str, code: str | None = None, constraint: str | None = None):
        super().__init__(message)
        self.code = code
        self.constraint = constraint


class StartupError(Exception):
    """The application is wired wrongly. Raised before it serves anything."""


class CliError(Exception):
    """`vector` used wrongly: a user mistake, not a traceback."""
