"""The rule for what a route returns: a type with named fields, never a plain `dict`."""

import dataclasses
import types
import typing
from collections.abc import AsyncIterable, Iterable, Mapping
from typing import Annotated, Any

from vector2.core.errors import StartupError
from vector2.core.reply import Reply
from vector2.core.types import hints, type_name

_USE_A_CLASS = "Return a dataclass or a Model, so the fields have names and types"


def check_answer(found: dict[str, Any], where: str) -> None:
    """Refuses a route with no return type, or with a `dict` or `Any` somewhere in its answer.

    It runs once, when the app starts. A `Reply` sets its own body and is left alone.
    """
    if "return" not in found:
        raise StartupError(f"{where} needs a return type, such as -> Order, or -> None. {_USE_A_CLASS}.")
    _check(found["return"], where, set())


def _check(hint: Any, here: str, seen: set[type]) -> None:
    while isinstance(hint, typing.TypeAliasType):
        hint = hint.__value__
    origin, inner = typing.get_origin(hint), typing.get_args(hint)
    if origin is Annotated:
        return _check(inner[0], here, seen)
    if isinstance(origin, typing.TypeAliasType):
        return _check(origin.__value__[inner], here, seen)
    if origin is typing.Literal or hint is None or hint is Reply:
        return None
    if origin in (typing.Union, types.UnionType):
        for member in inner:
            _check(member, here, seen)
        return None
    base = origin or hint
    if base is Any or base is object:
        raise StartupError(f"{here} returns {type_name(hint)}, which can be anything. {_USE_A_CLASS}.")
    if not isinstance(base, type):
        return None
    if issubclass(base, Mapping) or typing.is_typeddict(base):
        raise StartupError(f"{here} returns {type_name(hint)}. {_USE_A_CLASS}.")
    if dataclasses.is_dataclass(base):
        if base not in seen:
            seen.add(base)
            fields = hints(base, here)
            for field in dataclasses.fields(base):
                _check(fields.get(field.name, Any), f"{here}: {base.__name__}.{field.name}", seen)
        return None
    if issubclass(base, (list, tuple, set, frozenset)) or base in (Iterable, AsyncIterable) or (
        issubclass(base, AsyncIterable)
    ):
        if not inner:
            raise StartupError(f"{here} returns {type_name(hint)}. Say what is in it, such as list[Order].")
        # An async generator also names what it is sent, which no client sees.
        for member in inner[:1] if issubclass(base, AsyncIterable) else inner:
            if member is not Ellipsis:
                _check(member, here, seen)
    return None
