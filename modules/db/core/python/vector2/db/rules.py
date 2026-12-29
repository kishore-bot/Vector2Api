"""`only` of a `@rule` class: the rows of a model that a permission may see.

    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id

A row that a call writes must fit it too. `after`, written in the same way, says
something else about written rows.

It is read once, at startup, with stand-ins, as an `@db` function is. The database
module puts the condition into every plan that reads or changes the model, so no
Python runs for a request."""

import dataclasses
import inspect
import typing
from collections.abc import Callable, Iterable
from typing import Any

from vector2 import Caller
from vector2.db import context, encode, lower, source, steps as s
from vector2.db.model import Model
from vector2.db.recorder import TraceError, recording
from vector2.db.standins import SelfStand, Stand, _Guards
from vector2.db.values import CallerValue
from vector2.errors import StartupError

_PARTS = ("user_id", "tenant", "permissions")


@dataclasses.dataclass(frozen=True, slots=True, eq=False)
class Rule:
    name: str
    model: type
    cond: s.Cond
    #: What a written row must be; None: `cond` counts for it too.
    after: s.Cond | None = None


# The rule sets of the app, one for each permission; the number of a set is its place.
_sets: list[tuple[str, tuple[Rule, ...]]] = []


class _User(_Guards):
    """The caller while `only` is read: its values are plan values."""

    __slots__ = ()

    def __getattr__(self, name: str) -> Stand:
        if name not in _PARTS:
            raise TraceError("plan-self", f"user.{name} is not known to a row rule. Use user.user_id, user.tenant "
                                          "or user.permissions; for what a permission changes, give the route another one")
        return Stand(CallerValue("user" if name == "user_id" else name))


def read(cls: type) -> Rule:
    """The rule of `cls.only`, and of `cls.after` for the rows that are written.
    Raises StartupError with what to change."""
    model, cond = _method(cls, "only")
    if not hasattr(cls, "after"):
        return Rule(cls.__name__, model, cond)
    written, after = _method(cls, "after")
    if written is not model:
        raise StartupError(f"{cls.__name__}.after is about {written.__name__}, but only is about {model.__name__}. "
                           "Both take the same model")
    return Rule(cls.__name__, model, cond, after)


def _method(cls: type, name: str) -> tuple[type, s.Cond]:
    only = inspect.getattr_static(cls, name)
    where = f"{cls.__name__}.{name}"
    if not inspect.isfunction(only):
        raise StartupError(f"{where} must be a plain def: def {name}(self, row: Model, user: Caller) -> bool")
    hints = typing.get_type_hints(only)
    names = list(inspect.signature(only).parameters)[1:]
    users = [name for name in names if hints.get(name) is Caller]
    rows = [name for name in names if isinstance(hints.get(name), type) and issubclass(hints[name], Model)]
    if len(names) != 2 or len(users) != 1 or len(rows) != 1:
        raise StartupError(f"{where} takes one model and the caller: def {name}(self, row: Model, user: Caller) -> bool")
    model = hints[rows[0]]
    source.check(only, frozenset())
    with recording(only.__globals__) as recorder:
        try:
            result = only(SelfStand(frozenset(), _refuse), **{rows[0]: model, users[0]: _User()})
        except TraceError as error:
            raise StartupError(f"{where}: {error.reason}") from None
        except Exception as error:
            raise StartupError(f"{where}: {error}") from error
        if recorder.steps:
            raise StartupError(f"{where} decides with columns. Ask other rows with column.in_(find(Model.column, "
                               "where=[...])), not with a word that reads")
    return model, _cond(where, model, result)


def _refuse(name: str, args: tuple[Any, ...], kwargs: dict[str, Any]) -> None:
    raise StartupError("a row rule calls no function of its class")


def _cond(where: str, model: type, result: Any) -> s.Cond:
    if result is True:
        return s.All(())
    if result is False:
        return s.AnyOf(())
    try:
        found = lower.where(where, model, result)
    except TypeError as error:
        raise StartupError(str(error)) from None
    return found[0] if len(found) == 1 else s.All(found)


def use(sets: Iterable[tuple[str, Iterable[type]]]) -> None:
    """The rule sets of the app: for each permission the classes with `only`. From
    then on a `@db` call needs to know its sets and its caller."""
    _sets.clear()
    known: dict[type, Rule] = {}
    for permission, classes in sets:
        rules = []
        for cls in classes:
            if cls not in known:
                known[cls] = read(cls)
            rules.append(known[cls])
        _sets.append((permission, tuple(rules)))
    context.require(bool(_sets))


def number(permission: str) -> int | None:
    """The number of the rule set of a permission, or None when it has no rule."""
    return next((at for at, (name, _) in enumerate(_sets) if name == permission), None)


def arguments(ids: encode.Ids) -> tuple[Any, ...]:
    """The last value of `db.load/1` for one database: nothing without rules, else
    the rules on the models that the database has, and every set with its number.
    A rule alone never adds a model to a database."""
    if not _sets:
        return ()
    every = tuple(dict.fromkeys(rule for _, rules in _sets for rule in rules))
    chosen: list[Rule] = []
    cells: list[tuple[Any, ...]] = []
    while True:
        # Closes the catalog over its references, also those a rule brought in.
        ids.catalog()
        found = [rule for rule in every if rule not in chosen and ids.has(rule.model)]
        if not found:
            break
        for rule in found:
            cells.append((rule.name, ids.of(rule.model), encode.condition(rule.cond, ids),
                          None if rule.after is None else encode.condition(rule.after, ids)))
            chosen.append(rule)
    sets = tuple(tuple(chosen.index(rule) for rule in rules if rule in chosen) for _, rules in _sets)
    return ((tuple(cells), sets),)
