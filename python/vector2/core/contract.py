"""Boundaries between units: what one unit may use of another."""

import inspect
from collections.abc import Callable, Iterable
from functools import wraps

from vector2.core.caching import CACHE_MARK
from vector2.core.errors import BoundaryError, StartupError
from vector2.core.types import hints
from vector2.core.unit import CONTRACT_MARK, OPERATION_MARK, READ_METHODS
from vector2.jobs.api import JOB_MARK


def contract_of(cls: type) -> dict[str, Callable]:
    """The methods that other units may call, by name."""
    methods = {}
    for name in dir(cls):
        method = inspect.getattr_static(cls, name)
        served = marked(method, OPERATION_MARK) or marked(method, JOB_MARK)
        if not served and not marked(method, CONTRACT_MARK) and not marked(method, CACHE_MARK):
            continue
        where = f"{cls.__name__}.{name}"
        if not inspect.isfunction(method):
            raise StartupError(f"{where}: @query, @command or @contract must be the top decorator of a method")
        if not served:
            _require_types(method, where)
        methods[name] = method
    return methods


def marked(member: object, mark: str) -> bool:
    """Also sees a mark below `@staticmethod` or `@classmethod`, to refuse it."""
    return hasattr(getattr(member, "__func__", member), mark)


def view_of(unit: object, names: Iterable[str], events=None) -> object:
    """What other units get in place of the unit: its contract and nothing else.

    The methods are the unit's own, so a call costs the same as a direct one.
    """
    cls = type(unit)
    names = tuple(names)

    def refuse(self, name, *_):
        offer = ", ".join(names) or "nothing"
        raise BoundaryError(
            f"{cls.__name__}.{name} is private to {cls.__name__}. Other units may use: {offer}. "
            "Put @contract on a method to add it."
        )

    view = type(
        cls.__name__,
        (),
        {
            "__slots__": names,
            "__doc__": cls.__doc__,
            "__module__": cls.__module__,
            # `isinstance(view, Stock)` is true, as the type hint says.
            "__class__": property(lambda self: cls),
            "__getattr__": refuse,
            "__setattr__": refuse,
            "__delattr__": refuse,
            "__repr__": lambda self: f"<contract of {cls.__name__}>",
        },
    )()
    for name in names:
        method = getattr(unit, name)
        if events is not None and inspect.iscoroutinefunction(method) and not marked(method, CACHE_MARK):
            mark = getattr(method, OPERATION_MARK, None)
            method = _event_context(method, events, cls.__name__, mark is None or mark.method not in READ_METHODS)
        object.__setattr__(view, name, method)
    return view


def _event_context(call, events, where, can_publish):
    @wraps(call)
    async def in_unit(*args, **kwargs):
        with events.context(where, can_publish=can_publish):
            return await call(*args, **kwargs)

    return in_unit


def _require_types(method: Callable, where: str) -> None:
    found = hints(method, where)
    for param in list(inspect.signature(method).parameters.values())[1:]:
        if param.name not in found:
            raise StartupError(f"{where}({param.name}) needs a type, because other units rely on it")
    if "return" not in found:
        raise StartupError(f"{where} needs a return type, because other units rely on it")
