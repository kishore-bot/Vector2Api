"""`into=View`: a read answers a class with fewer fields than the model, and only
those columns are read. `page(into=TaskPage)` takes a dataclass of one list and one cursor."""

import dataclasses
import typing
from typing import Any

from vector2.db.kinds import unwrap_hint


def fields_of(word: str, model: type, view: Any) -> tuple[str, ...]:
    """The fields of `view`, each checked against the model."""
    if not isinstance(view, type) or not dataclasses.is_dataclass(view):
        raise TypeError(f"{word}(into=...) takes a dataclass with fields of {model.__name__}, not {view!r}")
    mine = typing.get_type_hints(model, include_extras=True)
    theirs = typing.get_type_hints(view, include_extras=True)
    columns = {found.name for found in dataclasses.fields(model)}
    names = []
    for found in dataclasses.fields(view):
        name = found.name
        if name not in columns:
            raise TypeError(f"{view.__name__}.{name}: {model.__name__} has no column {name}. Remove it from {view.__name__}")
        same(f"{view.__name__}.{name}", theirs[name], f"{model.__name__}.{name}", mine[name])
        names.append(name)
    if not names:
        raise TypeError(f"{view.__name__} has no field: name at least one column of {model.__name__}")
    return tuple(names)


def same(here: str, hint: Any, source: str, column: Any) -> None:
    """The type of a view field is the type of its column; a column that may be
    None needs `| None` in the view."""
    base, nullable = unwrap_hint(hint)
    wanted, may_be_none = unwrap_hint(column)
    if base != wanted:
        raise TypeError(f"{here} is {_name(base)}, but {source} is {_name(wanted)}: give both the same type")
    if may_be_none and not nullable:
        raise TypeError(f"{here} may be None, because {source} can be None: write {_name(wanted)} | None")


def _name(hint: Any) -> str:
    return hint.__name__ if isinstance(hint, type) else str(hint).replace("typing.", "")


@dataclasses.dataclass(frozen=True, slots=True)
class PageInto:
    """The page class, the view of one item, and the names of its two fields."""

    cls: type
    view: type
    items: str
    next: str


def page_into(model: type, cls: Any) -> PageInto:
    wanted = f"a dataclass with one list[View] and one str | None, such as\n    items: list[{model.__name__}View]\n    next: str | None"
    if not isinstance(cls, type) or not dataclasses.is_dataclass(cls):
        raise TypeError(f"page(into=...) takes {wanted}")
    hints = typing.get_type_hints(cls, include_extras=True)
    lists, cursors = [], []
    for found in dataclasses.fields(cls):
        base, nullable = unwrap_hint(hints[found.name])
        if typing.get_origin(base) is list:
            lists.append((found.name, unwrap_hint(typing.get_args(base)[0])[0]))
        elif base is str and nullable:
            cursors.append(found.name)
    if len(lists) != 1 or len(cursors) != 1 or len(dataclasses.fields(cls)) != 2:
        raise TypeError(f"page(into={cls.__name__}) needs {wanted}")
    return PageInto(cls, lists[0][1], lists[0][0], cursors[0])
