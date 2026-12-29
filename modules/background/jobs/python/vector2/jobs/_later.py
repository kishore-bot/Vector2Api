"""`self.method.later(...)`. Python only, because the arguments are Python objects
and only Python can wait; every rule is in the module."""

import dataclasses
import enum
import functools
import inspect
import json
from datetime import date, time, timedelta
from decimal import Decimal
from uuid import UUID

from vector2 import _loop
from vector2._engine import Secret, delta_text, module_ask, set_items
from vector2.db import context
from vector2.jobs._saga import StepMethod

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
    if isinstance(value, date | time):
        return value.isoformat()
    if isinstance(value, timedelta):
        return delta_text(value)
    if isinstance(value, set | frozenset):
        return set_items(value)
    if isinstance(value, (UUID, Decimal)):
        return str(value)
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {field.name: getattr(value, field.name) for field in dataclasses.fields(value) if field.init}
    raise TypeError(f"a job cannot take a {type(value).__name__}; pass plain values or a dataclass")


async def writing(what: str) -> int | None:
    """The transaction of the command, on the database of the jobs."""
    global _entry
    scope = context.current.get()
    if scope is not None and scope.writes is False:
        raise RuntimeError(f"{what} is not allowed in a @query, which only reads. Use a @command.")
    if _entry is None:
        _entry = await module_ask("jobs.open/1", (), None, "")
    return await context.transaction(_entry)


def payload(function, instance, args: tuple, kwargs: dict) -> bytes:
    """The arguments of a later run by their names, as JSON."""
    # Names that do not fit fail here or in the module, not in the worker. A part
    # of them: the engine gives `Caller` and the injected values itself.
    bound = inspect.signature(function).bind_partial(instance, *args, **kwargs)
    arguments = dict(list(bound.arguments.items())[1:])
    return json.dumps(arguments, default=_plain, allow_nan=False, separators=(",", ":")).encode()


async def _add(name: str, payload: bytes, after, key: str | None, mark) -> str:
    transaction = await writing(f"{name}.later")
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
        mark = self._function.__vector_work__[1]
        given = payload(self._function, self._instance, args, kwargs)
        return await _add(self._name, given, self._after, self._key, mark)

    async def batch(self, items, *, then=None, key: str | None = None) -> str:
        if self._key is not None:
            raise TypeError(f"{self._name}: give the key to batch(key=...), not to options()")
        if then is not None and not isinstance(then, _Bound):
            raise TypeError(f"{self._name}.batch: then= is a @job method, such as self.done")
        inputs = []
        for item in items:
            if not isinstance(item, tuple):
                raise TypeError(f"{self._name}.batch: each item is a tuple of arguments, such as (order,)")
            inputs.append(payload(self._function, self._instance, item, {}))
        transaction = await writing(f"{self._name}.batch")
        after = None if then is None else then._name
        values = (self._name, inputs, self._after, key, after, _loop.asker.get(), transaction)
        return await module_ask("jobs.batch/1", values, None, "")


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
    """Gives every job method of the app's classes its `later`, and every step of
    a saga its `start`."""
    global _entry
    # The settings may differ at this start.
    _entry = None
    for cls in classes:
        for attribute in dir(cls):
            member = inspect.getattr_static(cls, attribute)
            if not inspect.isfunction(member):
                continue
            declared = getattr(member, "__vector_work__", None)
            if declared is None and hasattr(member, "__vector2_step__"):
                raise TypeError(f"{cls.__name__}.{attribute} is a @step: mark the class with @saga")
            if declared is None or declared[0] != "jobs":
                continue
            part = declared[1].part
            if part == "step":
                setattr(cls, attribute, StepMethod(member, attribute))
            elif part == "":
                setattr(cls, attribute, _JobMethod(member, attribute))
