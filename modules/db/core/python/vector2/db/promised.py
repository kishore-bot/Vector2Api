"""The classes that routes written in Python promise for the items of a page.

Only the route knows them, so they are read at startup and given to the engine:
where such a class leaves out a field that the page sorts by, the cursor is
sealed, as when the page itself leaves it out."""

import dataclasses
import typing
from collections.abc import Iterable
from typing import Any

from vector2._hints import annotations_of
from vector2.db import decorator
from vector2.db.kinds import unwrap_hint
from vector2.db.model import Model
from vector2.db.results import Page


def pages(units: Iterable[type], answered: Iterable[Any]) -> tuple[tuple[str, tuple[str, ...]], ...]:
    """`(name, field names)` of each item class of a route. A class that is not here:
    `answered`, the types of the `@db` functions, whose own routes take those."""
    found: dict[type, None] = {}
    for unit in units:
        for cls in unit.__mro__:
            for value in vars(cls).values():
                mark = getattr(value, "__vector_operation__", None)
                # A route that is its own `@db` function answers its own plan.
                if mark is None or hasattr(value, decorator.DECLARED_ATTR):
                    continue
                _walk(mark.answer or _hints(value).get("return"), found, set())
    own: dict[type, None] = {}
    for hint in answered:
        _walk(hint, own, set())
    return tuple(
        (view.__qualname__, tuple(field.name for field in dataclasses.fields(view))) for view in found if view not in own
    )


def _hints(of: Any) -> dict[str, Any]:
    """The annotations; a name that exists only for a type checker stays a reference."""
    try:
        return typing.get_type_hints(of, include_extras=True)
    except NameError:
        found: dict[str, Any] = {}
        for one in reversed(getattr(of, "__mro__", (of,))):
            found.update(annotations_of(one))
        return found


def _walk(hint: Any, found: dict[type, None], seen: set[Any]) -> None:
    """Every page class inside `hint`: `Page[View]`, or a class with `items` and `next`."""
    hint, _ = unwrap_hint(hint)
    if hint in seen:
        return
    seen.add(hint)
    given = typing.get_args(hint)
    origin = typing.get_origin(hint) or hint
    if origin is Page:
        _item(given[0] if given else None, found)
    for inner in given:
        _walk(inner, found, seen)
    if origin is Page or not dataclasses.is_dataclass(origin):
        return
    hints = _hints(origin)
    if set(hints) == {"items", "next"}:
        listed, _ = unwrap_hint(hints["items"])
        if typing.get_origin(listed) is list:
            _item(typing.get_args(listed)[0], found)
    for inner in hints.values():
        _walk(inner, found, seen)


def _item(view: Any, found: dict[type, None]) -> None:
    view, _ = unwrap_hint(view)
    # A model is a whole row of its table.
    if isinstance(view, type) and dataclasses.is_dataclass(view) and not issubclass(view, Model):
        found[view] = None
