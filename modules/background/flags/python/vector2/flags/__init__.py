"""Typed feature flags evaluated against the request's verified caller."""

from annotationlib import get_annotations
from typing import get_type_hints

from vector2 import StartupError, _engine, _loop, provider

__all__ = ["age", "flags"]


class _Flag:
    def __init__(self, name: str):
        self.name = name

    def __get__(self, instance, owner=None):
        if instance is None:
            return self
        return _engine.module_call("flags.check/1", (_loop.asker.get(), self.name), bool, "")

    def __set__(self, instance, value):
        raise AttributeError("Change feature flags through the flags administration route")


def flags[T](cls: type[T]) -> type[T]:
    """Declare a provider whose bool attributes are evaluated for each request."""
    declared = {}
    hints = get_type_hints(cls)
    for name in get_annotations(cls):
        value = vars(cls).get(name)
        if hints[name] is not bool or type(value) not in (bool, int):
            raise TypeError(f"{cls.__name__}.{name} needs a bool annotation and a bool or percent default")
        declared[name] = value
    if not declared:
        raise TypeError(f"{cls.__name__} needs at least one flag")
    cls.__vector_flags__ = declared
    for name in declared:
        setattr(cls, name, _Flag(name))
    return provider(cls)


def _declare(classes):
    defaults = {}
    for cls in classes:
        for name, value in vars(cls).get("__vector_flags__", {}).items():
            previous = defaults.setdefault(name, value)
            if (100 * previous if type(previous) is bool else previous) != (
                100 * value if type(value) is bool else value
            ):
                raise StartupError(f"Flag {name} has two defaults. Give it the same default in each class.")
    if defaults:
        try:
            _engine.module_call("flags.declare/1", (list(defaults.items()),), None, "")
        except Exception as error:
            raise StartupError(str(error)) from None


def age() -> float:
    """Seconds since the worker last verified its snapshot."""
    return _engine.module_call("flags.age/1", (), float, "")


_loop.on_open.append(_declare)
