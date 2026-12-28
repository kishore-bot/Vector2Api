"""The way back for an `await self.name(...)` call: the cells that `db.run/1`
gives (json false) become the declared result type. A route that the engine
answers without Python never comes here."""

import dataclasses
import datetime
import decimal
import enum
import functools
import typing
import uuid
from collections.abc import Callable
from typing import Any

from vector2.db import steps as s
from vector2.db.cells import _EPOCH, _MICRO
from vector2.db.kinds import unwrap_hint
from vector2.db.results import Page


def result(answer: s.Answer, cell: Any, hint: Any) -> Any:
    """The value of the function, made from its answer and its cell."""
    if isinstance(answer, s.Nothing):
        return None
    if isinstance(answer, s.Scalar):
        return value_of(cell, hint)
    if isinstance(answer, s.Rows):
        if answer.single:
            return _build(answer.into or answer.model, answer.fields, cell)
        return _all(answer.into or answer.model, answer.fields, cell)
    if isinstance(answer, s.Paged):
        paged = answer.into
        items = _all(answer.model if paged is None else paged.view, answer.fields, cell[0])
        if paged is None:
            return Page(items=items, next=cell[1])
        return paged.cls(**{paged.items: items, paged.next: cell[1]})
    if isinstance(answer, s.Column):
        return value_of(cell, hint)
    if isinstance(answer, s.Grouped):
        cls = typing.get_args(hint)[0] if typing.get_origin(hint) is list else hint
        return _all(cls, answer.names, cell)
    if isinstance(answer, s.Object):
        hints = _hints(answer.cls)
        values = {name: result(part, item, hints[name]) for (name, part), item in zip(answer.parts, cell)}
        return answer.cls(**values)
    if isinstance(answer, s.ListOf):
        element = typing.get_args(unwrap_hint(hint)[0])[0]
        return [result(part, item, element) for part, item in zip(answer.items, cell, strict=True)]
    raise TypeError(f"{type(answer).__name__} is not an answer")


type Maker = Callable[[Any], Any]


def value_of(cell: Any, hint: Any) -> Any:
    """One cell made into the type `hint` says."""
    make = _maker(hint)
    return cell if make is None or cell is None else make(cell)


def _maker(hint: Any) -> Maker | None:
    """What turns a cell that is not NULL into `hint`. None: the cell is the value."""
    # Unwrapped first: a mark inside `Annotated` may have no hash.
    return _maker_of(unwrap_hint(hint)[0])


@functools.cache
def _maker_of(base: Any) -> Maker | None:
    """Worked out once per type, because a call may give thousands of rows."""
    if typing.get_origin(base) is list:
        element = _maker(typing.get_args(base)[0])
        if element is None:
            return list
        return lambda cell: [None if item is None else element(item) for item in cell]
    if base is datetime.datetime:
        return lambda cell: _EPOCH + _MICRO * cell[1]
    if base is datetime.date:
        return datetime.date.fromisoformat
    if base is decimal.Decimal:
        return decimal.Decimal
    if base is uuid.UUID:
        return uuid.UUID
    if isinstance(base, type):
        if dataclasses.is_dataclass(base):
            names = tuple(found.name for found in dataclasses.fields(base))
            return lambda cell: _build(base, names, cell)
        if issubclass(base, enum.Enum):
            return base
    return None


@functools.cache
def _fields(cls: type, names: tuple[str, ...]) -> tuple[tuple[str, Maker | None], ...]:
    hints = _hints(cls)
    return tuple((name, _maker(hints[name])) for name in names)


@functools.cache
def _hints(cls: type) -> dict[str, Any]:
    return typing.get_type_hints(cls, include_extras=True)


def _all(cls: type, names: tuple[str, ...], rows: Any) -> list[Any]:
    """One dataclass for each row. What no column needs to change is handed over as it is."""
    if any(make is not None for _, make in _fields(cls, names)):
        return [_build(cls, names, item) for item in rows]
    return [cls(**dict(zip(names, item, strict=True))) for item in rows]


def _build(cls: type, names: tuple[str, ...], cell: Any) -> Any:
    """A dataclass from its cells, in the order of `names`."""
    values = {
        name: item if make is None or item is None else make(item)
        for (name, make), item in zip(_fields(cls, names), cell, strict=True)
    }
    return cls(**values)
