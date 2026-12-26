"""Trace a function once, as startup does, and hand back its encoded plan and catalog."""

from vector2.db import encode, trace
from vector2.errors import StartupError


def plan_of(function, methods=None):
    """(plan, catalog) of one @db function, with ids made in order of use."""
    ids = encode.Ids()
    plan = trace.trace(function, methods or {})
    return encode.plan(plan, ids), ids.catalog()


def refused(function, methods=None) -> str:
    """The text of the startup error of a function that must be refused."""
    try:
        trace.trace(function, methods or {})
    except StartupError as error:
        return str(error)
    raise AssertionError(f"{function.__qualname__} was accepted, but it must be refused")
