"""`@cached(seconds=60)` above `@db`: the answers of the function are kept in the
memory of the worker until a write to a table that it reads.

It only marks, and gives back the same function: a decorator that wraps would
switch off the route that the engine answers without Python."""

from collections.abc import Callable
from typing import Any

from vector2.db.decorator import DECLARED_ATTR, Declared
from vector2.errors import StartupError

_MOST_SECONDS = 86_400
_WRITE = "write `@cached(seconds=60)` above `@db`, with seconds from 1 to 86400"


def cached(*args: Any, seconds: int | None = None) -> Callable[[Any], Any]:
    """Keeps the answers of a `@db` function for at most `seconds` seconds."""
    if args:
        name = getattr(args[0], "__qualname__", "a function")
        raise StartupError(f"vector2: @cached on {name} has no seconds: {_WRITE}")
    def mark(function: Any) -> Any:
        name = getattr(function, "__qualname__", repr(function))
        declared = getattr(function, DECLARED_ATTR, None)
        # `functools.wraps` copies the mark onto a decorator above `@db`.
        if not isinstance(declared, Declared) or declared.wrapper is not function:
            raise StartupError(f"vector2: @cached on {name}: it is no @db function here: {_WRITE}, directly above it")
        if declared.seconds is not None:
            raise StartupError(f"vector2: {name} has @cached twice: keep one")
        if type(seconds) is not int or not 1 <= seconds <= _MOST_SECONDS:
            raise StartupError(f"vector2: @cached(seconds={seconds!r}) on {name}: {_WRITE}")
        declared.seconds = seconds
        return function

    return mark
