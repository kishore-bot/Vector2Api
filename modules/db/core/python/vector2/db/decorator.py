"""`@db` marks a normal method whose body is a plan. It is traced once at startup
(`load.py`). Called from `async def` code with `await self.name(...)` it runs the
plan through the engine, inside the running transaction. After a load the wrapper
carries `__vector_direct__` = (wrapper, "db.run/1", entry, plan number, needs_tenant,
writes) so the engine can answer a route without Python."""

import dataclasses
import functools
import inspect
import re
import typing
from collections.abc import Callable
from typing import Any

from vector2.db import call
from vector2.db.messages import traced
from vector2.errors import StartupError

DECLARED_ATTR = "__vector_declared__"
DIRECT_ATTR = "__vector_direct__"
_NAME = re.compile(r"[a-z][a-z0-9_]*")


@dataclasses.dataclass(eq=False, slots=True)
class Declared:
    """One `@db` method, from the decorator until the app starts."""

    function: Callable[..., Any]
    name: str
    owner: str
    database: str | None
    signature: inspect.Signature
    wrapper: Any = None
    plan: Any = None
    hint: Any = None
    # What makes the value of an answer (`build.maker`), made when it is loaded.
    made: Any = None
    number: int | None = None
    needs_tenant: bool = False
    # The name of the function when its plan writes, else None.
    writer: str | None = None
    # A write in a database with audited models: the user of the request goes with it.
    audited: bool = False
    # What `@cached` says, else None.
    seconds: int | None = None
    replica: bool = False


def db(first: Any = None, /, *, replica: bool = False) -> Any:
    """Declare a database method, optionally allowing a read from a standby."""
    if type(replica) is not bool:
        raise StartupError("vector2: @db replica must be True or False")
    if first is None or isinstance(first, str):
        return lambda function: _declare(function, first, replica)
    return _declare(first, None, replica)


def _declare(function: Callable[..., Any], database: str | None, replica: bool) -> Any:
    place = _place(function)
    if database is not None and not _NAME.fullmatch(database):
        raise StartupError(f'vector2: {place}: @db("{database}") needs a database name: lower case letters, digits and _')
    if not inspect.isfunction(function) or inspect.iscoroutinefunction(function) or inspect.isgeneratorfunction(function):
        raise StartupError(traced(
            place, "@db goes on a normal def. An async def cannot be traced into a plan.",
            "a normal def with @db, which an async def route calls with await", "plan-await",
        ))
    declared = Declared(
        function=function,
        name=function.__name__,
        owner=f"{function.__module__}:{function.__qualname__.rpartition('.')[0]}",
        database=database,
        signature=inspect.signature(function),
        replica=replica,
    )

    # Read once: binding the signature at each call costs more than the call.
    parameters = list(declared.signature.parameters.values())[1:]
    plain = all(one.kind is inspect.Parameter.POSITIONAL_OR_KEYWORD for one in declared.signature.parameters.values())
    most = len(parameters)
    defaults = tuple(one.default for one in parameters if one.default is not inspect.Parameter.empty)
    least = most - len(defaults)

    @functools.wraps(function)
    async def method(self: Any, *args: Any, **kwargs: Any) -> Any:
        if declared.number is None:
            raise RuntimeError(
                f"{function.__qualname__} is not loaded: it must be a method of a unit, service or repo of the app, "
                "and the app must have started"
            )
        given = len(args)
        if plain and not kwargs and least <= given <= most:
            values = [*args, *defaults[given - least :]]
        else:
            # Names, or a call that does not fit: Python's own binding and message.
            bound = declared.signature.bind(self, *args, **kwargs)
            bound.apply_defaults()
            values = list(bound.arguments.values())[1:]
        return await call.run(
            database or "", declared.number, declared.needs_tenant, declared.made, values,
            declared.writer, declared.audited, declared.replica,
        )

    declared.wrapper = method
    setattr(method, DECLARED_ATTR, declared)
    return method


def _place(function: Any) -> str:
    code = getattr(function, "__code__", None)
    if code is None:
        return repr(function)
    return f"{code.co_filename}:{code.co_firstlineno} in {function.__qualname__}"


def hint_of(function: Callable[..., Any]) -> Any:
    return typing.get_type_hints(function, include_extras=True).get("return")
