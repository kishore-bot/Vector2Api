"""The answer of a typed call, built by the return annotation of the method. The
engine has already checked the answer; this only gives it back its classes."""

import base64
import dataclasses
import enum
import types
from datetime import date, datetime, time, timedelta
from decimal import Decimal
from typing import Annotated, Any, Literal, Union, get_args, get_origin, get_type_hints
from uuid import UUID

from vector2._engine import delta_of_json


def returned(function, value):
    """`value`, a plain JSON value, as what `function` says it returns. Without an
    annotation it stays plain."""
    hints = get_type_hints(function, include_extras=True)
    return value if "return" not in hints else _build(hints["return"], value)


def built(hint, value):
    """A plain JSON value as the type `hint`."""
    return _build(hint, value)


def _unsupported(hint) -> TypeError:
    return TypeError(f"client.call cannot build {hint!r}. Call by path with client.get or client.post")


def _build(hint, value):
    origin, parts = get_origin(hint), get_args(hint)
    if origin is Annotated:
        return _build(parts[0], value)
    if hint is Any or hint is object or hint is None or hint is type(None) or origin is Literal:
        return value
    if origin in (Union, types.UnionType):
        wanted = [part for part in parts if part is not type(None)]
        if value is None and len(wanted) < len(parts):
            return None
        if len(wanted) != 1:
            raise _unsupported(hint)
        return _build(wanted[0], value)
    if origin in (list, set, frozenset):
        return origin(_build(parts[0], item) for item in value)
    if origin is tuple:
        if len(parts) == 2 and parts[1] is Ellipsis:
            return tuple(_build(parts[0], item) for item in value)
        return tuple(_build(part, item) for part, item in zip(parts, value, strict=True))
    if origin is dict:
        # JSON has only text as keys.
        key_of = int if parts[0] is int else lambda key: _build(parts[0], key)
        return {key_of(key): _build(parts[1], item) for key, item in value.items()}
    if not isinstance(hint, type):
        raise _unsupported(hint)
    return _instance(hint, value)


def _instance(cls: type, value):
    if cls in (str, int, bool, list, dict):
        return value
    if cls is float:
        return float(value)
    if issubclass(cls, enum.Enum) or cls in (Decimal, UUID):
        return cls(value)
    if cls in (date, datetime, time):
        return cls.fromisoformat(value)
    if cls is timedelta:
        return delta_of_json(value)
    if cls is bytes:
        return base64.urlsafe_b64decode(value + "=" * (-len(value) % 4))
    # A dataclass or a model: its fields by name.
    hints = get_type_hints(cls, include_extras=True)
    if not isinstance(value, dict) or not hints:
        raise _unsupported(cls)
    given = {name: _build(hints[name], item) for name, item in value.items() if name in hints}
    if dataclasses.is_dataclass(cls):
        late = {field.name for field in dataclasses.fields(cls) if not field.init}
        given = {name: item for name, item in given.items() if name not in late}
    return cls(**given)
