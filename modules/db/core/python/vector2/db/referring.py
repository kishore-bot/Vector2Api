"""The models that no `@db` function uses but that point, by a `Ref`, to one that
does: the classes are all known at the start."""

import sys
import typing
from collections.abc import Iterable
from typing import Any

from vector2.db.markers import Ref
from vector2.db.model import Model, decl_of


def models(used: Iterable[type]) -> tuple[type, ...]:
    """Also those that point to one of them, and so on."""
    known = dict.fromkeys(used)
    tables = {decl_of(cls).table for cls in known}
    found: list[type] = []
    # Every model comes directly from `Model`, so these are all that are loaded.
    left = [cls for cls in Model.__subclasses__() if cls not in known]
    while True:
        more = [cls for cls in left if decl_of(cls).table not in tables and _points_to(cls, known)]
        if not more:
            return tuple(found)
        for cls in more:
            if decl_of(cls).table not in tables:
                known[cls] = None
                tables.add(decl_of(cls).table)
                found.append(cls)
        left = [cls for cls in left if cls not in known]


def _points_to(cls: type, known: dict[type, None]) -> bool:
    try:
        hints = typing.get_type_hints(cls, include_extras=True)
    except NameError:
        # Such a class cannot be a table.
        return False
    for rule in _refs(tuple(hints.values())):
        target: Any = rule.model
        if isinstance(target, str):
            target = cls if target == cls.__name__ else getattr(sys.modules.get(cls.__module__), target, None)
        if target in known:
            return True
    return False


def _refs(hints: tuple[Any, ...]) -> Iterable[Ref]:
    for hint in hints:
        if isinstance(hint, Ref):
            yield hint
        elif isinstance(hint, typing.TypeAliasType):
            yield from _refs((hint.__value__,))
        else:
            yield from _refs(typing.get_args(hint) + getattr(hint, "__metadata__", ()))
