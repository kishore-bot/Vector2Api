"""The kind of a column, read from its type hint. The kinds are those of `Kind`
in `modules/db/core/src/model.rs`. Limits such as MaxLen are refused here, because
the catalog has no place for them yet."""

import dataclasses
import datetime
import decimal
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
    uuid.UUID: "uuid",
    decimal.Decimal: "decimal",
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
    if origin is list or base is list:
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
        f"{here} has the type {base!r}. Use int, float, str, bool, date, datetime, UUID, Decimal or list[...]."
    )
