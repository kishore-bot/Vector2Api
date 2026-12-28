"""The kind of a column, read from its type hint. The kinds are those of `Kind`
in `modules/db/core/src/model.rs`. The one limit of the catalog is the MaxLen of
`bytes`; `schema.py` refuses the other rules."""

import dataclasses
import datetime
import decimal
import enum
import types
import typing
import uuid
from typing import Annotated, Any, Union

from vector2.errors import StartupError

KIND_OF: dict[type, str] = {
    bool: "bool",
    int: "int",
    float: "float",
    str: "text",
    datetime.datetime: "time",
    datetime.date: "date",
    datetime.time: "timeofday",
    datetime.timedelta: "duration",
    uuid.UUID: "uuid",
    decimal.Decimal: "decimal",
    bytes: "bytes",
}


def unwrap_hint(hint: Any) -> tuple[Any, bool]:
    """The type under `Annotated`, `type X = ...` and `| None`, and whether it has None."""
    nullable = False
    while True:
        if isinstance(hint, typing.TypeAliasType):
            hint = hint.__value__
        elif typing.get_origin(hint) is Annotated:
            hint = typing.get_args(hint)[0]
        elif typing.get_origin(hint) in (Union, types.UnionType):
            members = typing.get_args(hint)
            nullable = nullable or type(None) in members
            rest = [member for member in members if member is not type(None)]
            if len(rest) != 1:
                return hint, nullable
            hint = rest[0]
        else:
            return hint, nullable


def kind_and_nullable(hint: Any, here: str) -> tuple[str, bool]:
    base, nullable = unwrap_hint(hint)
    origin = typing.get_origin(base)
    if origin is dict or base is dict:
        raise StartupError(f"{here} is a dict. A dict has no fixed shape: use list[...], or columns of a model")
    if origin is list or base is list or origin in _SETS or base in _SETS:
        return "json", nullable
    if isinstance(base, type) and dataclasses.is_dataclass(base):
        raise StartupError(f"{here} is the dataclass {base.__name__}. Store its fields as columns, or as a list[...]")
    if typing.get_origin(base) is typing.Literal:
        raise StartupError(
            f"{here}: Literal choices are not in the catalog yet. Use str and check the value in the request class."
        )
    if isinstance(base, type) and base in KIND_OF:
        return KIND_OF[base], nullable
    raise StartupError(
        f"{here} has the type {base!r}. Use int, float, str, bool, bytes, date, datetime, "
        "time, timedelta, UUID, Decimal, list[...] or set[...]."
    )


# A set is stored as a list of its values in order.
_SETS = (set, frozenset)


def _set_of(base: Any, here: str, seen: tuple[type, ...]) -> Any:
    args = typing.get_args(base)
    item, nullable = unwrap_hint(args[0]) if args else (None, False)
    single = isinstance(item, type) and (item in KIND_OF and item is not bytes or issubclass(item, enum.Enum))
    if not single or nullable:
        raise StartupError(f"{here} is {base!r}. A set holds single values, such as str, int, UUID, date or an Enum")
    return ("list", shape_of(item, f"{here}[]", seen))


# How deep a JSON field may nest, well under what the engine reads.
_DEEPEST = 32


def shape_of(hint: Any, here: str, seen: tuple[type, ...] = ()) -> Any:
    """The shape of what a JSON field holds, as the core reads it: the name of a
    kind, ("optional", shape), ("list", shape) or ("record", ((name, shape), ...))."""
    base, nullable = unwrap_hint(hint)
    shape = _shape(base, here, seen)
    return ("optional", shape) if nullable else shape


def _shape(base: Any, here: str, seen: tuple[type, ...]) -> Any:
    if len(seen) > _DEEPEST or here.count("[]") > _DEEPEST:
        raise StartupError(f"{here} is nested too deeply for a column. Give the inner part a model of its own")
    if typing.get_origin(base) is list:
        return ("list", shape_of(typing.get_args(base)[0], f"{here}[]", seen))
    if typing.get_origin(base) in _SETS:
        return _set_of(base, here, seen)
    if base is list or base in _SETS:
        raise StartupError(f"{here} is a list of anything. Write the type of its items, such as list[str]")
    if typing.get_origin(base) is dict or base is dict or base is Any:
        raise StartupError(
            f"{here} is {base!r}, which has no fixed shape. Use a dataclass, or a list of one with a name and a value"
        )
    if isinstance(base, type) and dataclasses.is_dataclass(base):
        if base in seen:
            raise StartupError(f"{here}: {base.__name__} holds itself, so it has no fixed shape. Use a model and a Ref")
        hints = typing.get_type_hints(base, include_extras=True)
        members = tuple(
            (found.name, shape_of(hints[found.name], f"{here}.{found.name}", (*seen, base)))
            for found in dataclasses.fields(base)
        )
        return ("record", members)
    if isinstance(base, type) and issubclass(base, enum.Enum):
        kinds = {KIND_OF.get(type(member.value)) for member in base}
        if len(kinds) == 1 and None not in kinds:
            return kinds.pop()
        raise StartupError(f"{here}: the values of {base.__name__} need one type, such as all str or all int")
    if base is bytes:
        raise StartupError(f"{here}: a JSON field cannot hold bytes. Give the bytes a column of their own")
    if isinstance(base, type) and base in KIND_OF:
        return KIND_OF[base]
    raise StartupError(
        f"{here} has the type {base!r}, which a JSON field cannot hold. "
        "Use int, float, str, bool, date, datetime, time, timedelta, UUID, Decimal, an Enum, a dataclass, "
        "list[...] or set[...] of these"
    )
