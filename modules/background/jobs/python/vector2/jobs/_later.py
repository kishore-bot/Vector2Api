"""`self.method.later(...)`. Python only, because the arguments are Python objects
and only Python can wait; every rule is in the module."""

import dataclasses
import enum
import functools
import inspect
import json
from datetime import date
from decimal import Decimal
from uuid import UUID

from vector2 import _loop
from vector2._engine import Secret, module_ask
from vector2.db import context

# The database entry of the job tables, asked once.
_entry: str | None = None


def job_id() -> str:
    """The id of the job that runs here, the same over all its tries."""
    value = _loop.work_id.get()
    if value is None:
        raise RuntimeError("call job_id() inside a running job")
    return value


def _plain(value):
    """The values that JSON has no form for, as the app's parameters read them."""
    if isinstance(value, Secret):
        raise TypeError("a job cannot take a Secret; read the secret inside the job")
    if isinstance(value, enum.Enum):
        return value.value
    if isinstance(value, date):
        return value.isoformat()
    if isinstance(value, (UUID, Decimal)):
        return str(value)
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {field.name: getattr(value, field.name) for field in dataclasses.fields(value) if field.init}
    raise TypeError(f"a job cannot take a {type(value).__name__}; pass plain values or a dataclass")


async def _add(name: str, arguments: dict, after, key: str | None, mark) -> str:
    global _entry
    scope = context.current.get()
    if scope is not None and scope.writes is False:
        raise RuntimeError(f"{name}.later is not allowed in a @query, which only reads. Use a @command.")
    payload = json.dumps(arguments, default=_plain, allow_nan=False, separators=(",", ":")).encode()
    if _entry is None:
        _entry = await module_ask("jobs.open/1", (), None, "")
    transaction = await context.transaction(_entry)
    declared = (mark.retries, mark.priority, mark.allow)
    values = (name, payload, after, key, _loop.asker.get(), transaction, declared)
    return await module_ask("jobs.add/1", values, None, "")


class _Bound:
    """A job method of one object."""

    def __init__(self, function, instance, name: str, after=None, key: str | None = None):
        self._function = function
        self._instance = instance
        self._name = name
        self._after = after
        self._key = key
        functools.update_wrapper(self, function)
        inspect.markcoroutinefunction(self)

    def __call__(self, *args, **kwargs):
        return self._function(self._instance, *args, **kwargs)

    def options(self, *, after=None, key: str | None = None) -> "_Bound":
        return _Bound(self._function, self._instance, self._name, after, key)

    async def later(self, *args, **kwargs) -> str:
        # Names that do not fit fail here or in the module, not in the worker. A
        # part of them: the engine gives `Caller` and the injected values itself.
        bound = inspect.signature(self._function).bind_partial(self._instance, *args, **kwargs)
        arguments = dict(list(bound.arguments.items())[1:])
        mark = self._function.__vector_work__[1]
        return await _add(self._name, arguments, self._after, self._key, mark)


class _JobMethod:
    """Stands in the class for a job method, so that an object's method knows its name."""

    # The engine runs a handler in the scope of the modules when one of its classes
    # has this mark, so `later` can join the transaction and see a @query.
    __vector_direct__ = None

    def __init__(self, function, attribute: str):
        self._function = function
        self._attribute = attribute
        functools.update_wrapper(self, function)
        inspect.markcoroutinefunction(self)

    def __get__(self, instance, owner):
        if instance is None:
            return self._function
        return _Bound(self._function, instance, f"{owner.__name__}.{self._attribute}")


def prepare(classes) -> None:
    """Gives every job method of the app's classes its `later`."""
    global _entry
    # The settings may differ at this start.
    _entry = None
    for cls in classes:
        for attribute in dir(cls):
            member = inspect.getattr_static(cls, attribute)
            declared = getattr(member, "__vector_work__", None)
            if declared is not None and declared[0] == "jobs" and inspect.isfunction(member):
                setattr(cls, attribute, _JobMethod(member, attribute))
