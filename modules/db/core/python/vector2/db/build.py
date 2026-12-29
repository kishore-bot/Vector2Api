"""The way back for an `await self.name(...)` call: the cells that `db.run/1`
gives (json false) become the declared result type. A route that the engine
answers without Python never comes here.

What each answer is made of is worked out once, when the function is loaded, into
a description that the engine reads (`vector2._engine.Maker`). A call then makes
the objects in Rust, straight from the cells."""

import dataclasses
import datetime
import decimal
import enum
import functools
import typing
import uuid
from typing import Any

from vector2.db import steps as s
from vector2.db.cells import _EPOCH, _MICRO
from vector2.db.kinds import unwrap_hint
from vector2.db.results import Page

# Lazy: the engine module is loaded on the first call, not at import.
lazy from vector2 import _engine


def maker(answer: s.Answer, hint: Any) -> Any:
    """What makes the value of the function from its answer: `maker.make(reply)`."""
    return _engine.Maker(_answer(answer, hint))


def _answer(answer: s.Answer, hint: Any) -> Any:
    if isinstance(answer, s.Nothing):
        return ("nothing",)
    if isinstance(answer, s.Scalar | s.Column):
        return _value(hint)
    if isinstance(answer, s.Rows):
        row = _object(answer.into or answer.model, answer.fields)
        return row if answer.single else ("list", row)
    if isinstance(answer, s.Paged):
        paged = answer.into
        items = ("list", _object(answer.model if paged is None else paged.view, answer.fields))
        if paged is None:
            return ("object", Page, ("items", "next"), (items, None))
        return ("object", paged.cls, (paged.items, paged.next), (items, None))
    if isinstance(answer, s.Grouped):
        cls = typing.get_args(hint)[0] if typing.get_origin(hint) is list else hint
        return ("list", _object(cls, answer.names))
    if isinstance(answer, s.Object):
        hints = _hints(answer.cls)
        names = tuple(name for name, _ in answer.parts)
        return ("object", answer.cls, names, tuple(_answer(part, hints[name]) for name, part in answer.parts))
    if isinstance(answer, s.ListOf):
        element = typing.get_args(unwrap_hint(hint)[0])[0]
        return ("each", tuple(_answer(part, element) for part in answer.items))
    raise TypeError(f"{type(answer).__name__} is not an answer")


def _value(hint: Any, above: tuple[type, ...] = ()) -> Any:
    """One cell made into the type `hint` says. None: the cell is the value. `above`
    are the dataclasses that hold this one."""
    # Unwrapped first: a mark inside `Annotated` may have no hash.
    base = unwrap_hint(hint)[0]
    if typing.get_origin(base) is list:
        return ("list", _value(typing.get_args(base)[0], above))
    if base is datetime.datetime:
        return ("time", _EPOCH, _MICRO)
    if base is datetime.date:
        return ("call", datetime.date.fromisoformat)
    if base is datetime.time:
        return ("call", datetime.time.fromisoformat)
    if base is datetime.timedelta:
        # The cell is the whole number of the database, or ("span", it).
        return ("call", _span)
    if typing.get_origin(base) in (set, frozenset):
        return ("set", typing.get_origin(base), _value(typing.get_args(base)[0], above))
    if base is decimal.Decimal or base is uuid.UUID:
        return ("call", base)
    if isinstance(base, type):
        if dataclasses.is_dataclass(base):
            # A class that holds itself has no end: its inner ones are made on the way.
            if base in above:
                return ("call", functools.partial(_again, base))
            names = tuple(found.name for found in dataclasses.fields(base))
            return _object(base, names, above)
        if issubclass(base, enum.Enum):
            return ("call", base)
    return None


def _span(cell: int | list[Any]) -> datetime.timedelta:
    return datetime.timedelta(microseconds=cell if isinstance(cell, int) else cell[1])


def _object(cls: type, names: tuple[str, ...], above: tuple[type, ...] = ()) -> Any:
    """A dataclass from its cells, in the order of `names`."""
    hints = _hints(cls)
    return ("object", cls, names, tuple(_value(hints[name], (*above, cls)) for name in names))


def _again(cls: type, cell: Any) -> Any:
    return _inner(cls).make(cell)


@functools.cache
def _inner(cls: type) -> Any:
    return _engine.Maker(_value(cls))


@functools.cache
def _hints(cls: type) -> dict[str, Any]:
    return typing.get_type_hints(cls, include_extras=True)
