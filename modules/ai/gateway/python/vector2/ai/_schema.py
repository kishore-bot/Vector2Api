"""JSON Schema for a dataclass, and the checked decoding of a model's JSON answer into it.

This is declaration work only: the shape of a type becomes JSON Schema text, and a
model's text is checked against the same shape. The provider does the rest. An error
names the field, never the value, so the model's text stays out of logs.
"""

import dataclasses
import json
import types
import typing

__all__ = ["schema_text", "decode"]

_SCALARS = {str: "string", int: "integer", float: "number", bool: "boolean"}


def schema_text(cls: type) -> str:
    """The JSON Schema text of a dataclass. Every field is required, as the strict mode of the providers asks."""
    if not dataclasses.is_dataclass(cls):
        raise TypeError(f"{cls!r} is not a dataclass; a typed answer or tool needs one")
    return json.dumps(_object(cls), separators=(",", ":"), sort_keys=True)


def _object(cls: type) -> dict:
    hints = typing.get_type_hints(cls)
    names = [field.name for field in dataclasses.fields(cls)]
    return {
        "type": "object",
        "properties": {name: _node(hints[name], f"{cls.__name__}.{name}") for name in names},
        "required": names,
        "additionalProperties": False,
    }


def _node(hint: object, where: str) -> dict:
    if hint in _SCALARS:
        return {"type": _SCALARS[hint]}
    origin = typing.get_origin(hint)
    if origin is typing.Union or origin is types.UnionType:
        args = typing.get_args(hint)
        if len(args) == 2 and type(None) in args:
            (inner,) = [arg for arg in args if arg is not type(None)]
            return {"anyOf": [_node(inner, where), {"type": "null"}]}
        raise TypeError(f"{where}: a typed answer allows only T | None, not a wider union")
    if origin is list:
        (item,) = typing.get_args(hint)
        return {"type": "array", "items": _node(item, where)}
    if dataclasses.is_dataclass(hint):
        return _object(hint)
    raise TypeError(f"{where}: a typed answer cannot hold this type; use str, int, float, bool, list, a dataclass or T | None")


def decode[T](cls: type[T], text: str) -> T:
    """Reads the model's JSON text as `cls`. A mismatch raises ValueError that names the field only."""
    try:
        value = json.loads(text)
    except ValueError:
        raise ValueError(f"the model answer is not JSON for {cls.__name__}") from None
    return _build(cls, value, cls.__name__)


def _build(hint: object, value: object, where: str):
    if hint in _SCALARS:
        return _scalar(hint, value, where)
    origin = typing.get_origin(hint)
    if origin is typing.Union or origin is types.UnionType:
        if value is None:
            return None
        (inner,) = [arg for arg in typing.get_args(hint) if arg is not type(None)]
        return _build(inner, value, where)
    if origin is list:
        if not isinstance(value, list):
            raise ValueError(f"{where} must be a list")
        (item,) = typing.get_args(hint)
        return [_build(item, element, where) for element in value]
    if dataclasses.is_dataclass(hint):
        return _instance(hint, value, where)
    raise TypeError(f"{where}: a typed answer cannot hold this type")


def _scalar(hint: type, value: object, where: str):
    ok = {str: isinstance(value, str), int: type(value) is int, bool: isinstance(value, bool),
          float: isinstance(value, (int, float)) and not isinstance(value, bool)}[hint]
    if not ok:
        raise ValueError(f"{where} must be {hint.__name__}")
    # An `int` of the app has 64 bits, as in a request and in a database.
    if hint is int and not -(2**63) <= value < 2**63:
        raise ValueError(f"{where} is a number past 64 bits")
    if hint is not float:
        return value
    try:
        return float(value)
    except OverflowError:
        raise ValueError(f"{where} is a number past the largest float") from None


def _instance(cls: type, value: object, where: str):
    if not isinstance(value, dict):
        raise ValueError(f"{where} must be a JSON object")
    hints = typing.get_type_hints(cls)
    names = [field.name for field in dataclasses.fields(cls)]
    extra = set(value) - set(names)
    if extra:
        raise ValueError(f"{where} has fields it does not declare")
    values = {}
    for name in names:
        if name not in value:
            raise ValueError(f"{where}.{name} is missing")
        values[name] = _build(hints[name], value[name], f"{where}.{name}")
    return cls(**values)
