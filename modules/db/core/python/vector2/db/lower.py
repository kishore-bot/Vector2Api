"""Turns what the words were given (builders from `conditions.py`, `column.py`)
into plan nodes (`steps.py`). Every column is checked against the model it is
used on, so `find(Task, where=[Project.archived == False])` is refused here."""

import dataclasses
import typing
from collections.abc import Iterable
from typing import Any

from vector2 import errors
from vector2.db import conditions as c
from vector2.db import steps as s
from vector2.db.column import Arith, Column, Sort
from vector2.db.markers import SoftDelete
from vector2.db.model import decl_of
from vector2.db.schema import _rules
from vector2.db.standins import ListStand, RecordStand, Stand, _hints, plain, unwrap
from vector2.db.values import Arg, ColumnOf, Math
from vector2.errors import Conflict, Forbidden, Invalid, NotFound, Unavailable, VectorError

# Raised as they are: the engine knows their codes. Any other class goes with
# its status, or it would reach the client as a 422.
_BASES = (Conflict, Forbidden, Invalid, NotFound, Unavailable)


def where(word: str, model: type, items: Any) -> tuple[s.Cond, ...]:
    """`where=[...]` or `where=cond`: the conditions on the columns of `model`."""
    if isinstance(items, c.Condition):
        items = (items,)
    elif isinstance(items, list | tuple):
        items = tuple(items)
    else:
        raise TypeError(f"{word}(where=[...]) takes a list of conditions, such as [Task.status == status]")
    return tuple(_cond(word, model, item) for item in items)


def _cond(word: str, model: type, item: Any) -> s.Cond:
    if isinstance(item, c.Compare):
        column = _own(word, model, item.column)
        return s.Compare(model, column.name, item.sign, plain(item.value))
    if isinstance(item, c.Within):
        column = _own(word, model, item.column)
        if isinstance(item.values, c.SubFind):
            sub = item.values
            _own(word, sub.model, _column(sub.model, sub.name))
            return s.InRows(model, column.name, sub.model, sub.name, where(word, sub.model, sub.wheres))
        return s.Within(model, column.name, plain(item.values))
    if isinstance(item, c.Text):
        column = _own(word, model, item.column)
        return s.Text(item.kind, model, column.name, plain(item.value))
    if isinstance(item, c.Both):
        parts = (_cond(word, model, item.left), _cond(word, model, item.right))
        return s.All(parts) if item.op == "and" else s.AnyOf(parts)
    if isinstance(item, c.Negate):
        return s.Not(_cond(word, model, item.part))
    if isinstance(item, c.Optional):
        return s.Given(_cond(word, model, item.part), _arg_of(word, item.part))
    if isinstance(item, c.Holds):
        raise TypeError(
            f"{word}(where=...) compares values, not a column. Use a column, such as Task.id == task.id, "
            "or check(...) for a rule on values"
        )
    raise TypeError(f"{word}(where=...) takes a condition on a column, such as Task.status == status, not {item!r}")


def _arg_of(word: str, part: Any) -> Arg:
    """The one argument of `optional(cond)`. It may stand in several places: both
    sides of an `|`, or the `where=` of a `find` inside `in_(...)`."""
    found: dict[tuple[int, tuple[int, ...]], Arg] = {}
    _args(word, part, found)
    if len(found) != 1:
        raise TypeError(
            f"optional(...) in {word} needs a condition on one argument, such as optional(Task.status == status)"
        )
    return next(iter(found.values()))


def _args(word: str, part: Any, found: dict[tuple[int, tuple[int, ...]], Arg]) -> None:
    if isinstance(part, c.Both):
        for side in (part.left, part.right):
            mine: dict[tuple[int, tuple[int, ...]], Arg] = {}
            _args(word, side, mine)
            if not mine:
                raise TypeError(
                    f"optional(...) in {word} leaves out both sides of | or & together, so each side needs the argument. "
                    "Write the other condition outside optional(...)"
                )
            found.update(mine)
        return
    if isinstance(part, c.Negate | c.Optional):
        _args(word, part.part, found)
        return
    if isinstance(part, c.Within) and isinstance(part.values, c.SubFind):
        for item in part.values.wheres:
            _args(word, item, found)
        return
    value = part.value if isinstance(part, c.Compare | c.Text) else part.values if isinstance(part, c.Within) else None
    if isinstance(value, Stand) and isinstance(value._v, Arg):
        found[(value._v.index, tuple(value._v.path))] = value._v


def _column(model: type, name: str) -> Column:
    found = getattr(model, name, None)
    if not isinstance(found, Column):
        raise TypeError(f"{model.__name__} has no column {name}")
    return found


def _own(word: str, model: type, column: Any) -> Column:
    """The column, when it belongs to `model`. Another model's column is refused."""
    if not isinstance(column, Column):
        raise TypeError(f"{word}(...) needs a column of {model.__name__}, such as {model.__name__}.id")
    if column.model is not model:
        raise TypeError(
            f"{word}({model.__name__}) cannot use {column!r}: that column belongs to {column.model.__name__}. "
            f"Use {model.__name__}'s own columns, or find(...) of {column.model.__name__}"
        )
    if column.name not in {found.name for found in dataclasses.fields(model)}:
        raise TypeError(f"{model.__name__} has no column {column.name}")
    return column


def holds(word: str, condition: Any) -> s.Test:
    """`check(...)` takes conditions on values: `project.archived == False`, `a & b`, `~a`."""
    if isinstance(condition, c.Holds):
        return s.Holds(plain(condition.left), condition.sign, plain(condition.right))
    if isinstance(condition, c.Both):
        parts = (holds(word, condition.left), holds(word, condition.right))
        return s.All(parts) if condition.op == "and" else s.AnyOf(parts)
    if isinstance(condition, c.Negate):
        return s.Not(holds(word, condition.part))
    if isinstance(condition, c.Compare | c.Within | c.Text):
        raise TypeError(
            f"{word}(...) compares a column, such as {condition.column!r}. Use where=[...] on a read, "
            "or compare a field of a row that an earlier step gave"
        )
    raise TypeError(f"{word}(...) takes a condition on values, such as check(project.archived == False, ...)")


def order(word: str, model: type, items: Any) -> tuple[s.Order, ...]:
    """`order=Task.id`, `Task.id.desc()` or a list of them: columns of `model` only. A column by itself
    sorts upwards."""
    if isinstance(items, Column | Sort):
        found: Iterable[Any] = [items]
    elif isinstance(items, list | tuple):
        found = items
    else:
        raise TypeError(f"{word}(order=...) takes a column of {model.__name__}, Column.desc(), or a list of them")
    result = []
    for one in found:
        sort = one.asc() if isinstance(one, Column) else one
        if not isinstance(sort, Sort) or sort.column is None:
            raise TypeError(f"{word}(order=...) takes a column of {model.__name__} or Column.desc()")
        result.append(s.Order(_own(word, model, sort.column).name, sort.down))
    return tuple(result)


def sets(word: str, model: type, values: dict[str, Any]) -> tuple[tuple[str, Any], ...]:
    """The fields of a write. The tenant is never set here; a change may use its own columns."""
    tenant = _tenant_of(model)
    result = []
    for name, value in values.items():
        if name == tenant:
            raise TypeError(f"{word}({model.__name__}) cannot set {name}: the server supplies the tenant")
        if name not in {found.name for found in dataclasses.fields(model)}:
            raise TypeError(f"{model.__name__} has no field {name}")
        if isinstance(value, Arith):
            column = _own(word, model, value.column)
            result.append((name, Math(value.op, ColumnOf(model, column.name), plain(value.value))))
        elif isinstance(value, Column):
            result.append((name, ColumnOf(model, _own(word, model, value).name)))
        else:
            records_in_order(model, name, value)
            result.append((name, plain(value)))
    return tuple(result)


def marks_deleted(model: type, name: str) -> bool:
    """Whether the field is the `Deleted` one."""
    return any(isinstance(rule, SoftDelete) for rule in _rules(_hints(model)[name]))


def records_in_order(model: type, name: str, value: object) -> None:
    """A record goes into a JSON field by the place of its fields, so a class with
    another order of the same types would put values under the wrong names."""
    if isinstance(value, ListStand | RecordStand):
        _same_order(value, _hints(model)[name], f"{model.__name__}.{name}")


def _same_order(stand: object, hint: Any, here: str) -> None:
    base = unwrap(hint)
    if isinstance(stand, ListStand) and typing.get_origin(base) is list:
        _same_order(stand._item, typing.get_args(base)[0], here)
    elif isinstance(stand, RecordStand) and isinstance(base, type) and dataclasses.is_dataclass(base):
        given = [found.name for found in dataclasses.fields(stand._cls)]
        wanted = [found.name for found in dataclasses.fields(base)]
        if given != wanted:
            raise TypeError(
                f"{here} holds {base.__name__}({', '.join(wanted)}), but the value is "
                f"{stand._cls.__name__}({', '.join(given)}). A record is stored by the order of its fields: "
                "give both classes the same fields in the same order"
            )
        for member in wanted:
            _same_order(getattr(stand, member), _hints(base)[member], f"{here}.{member}")


def refusal(error: Any) -> s.Refusal:
    """The code and the text of an error, as a `check` gives them. A class of your
    own goes as `status:code:class`, which the engine reads back: the answer has
    its status and code, and in Python the same error is raised again."""
    if not isinstance(error, VectorError):
        raise TypeError("check(cond, Error(...)) needs an error class of vector2, such as Conflict('...')")
    kind = type(error)
    message = error.args[0] if error.args else ""
    if not isinstance(message, str) or not message:
        raise TypeError("check(cond, Error('text')) needs a constant text for the client, and it cannot be empty")
    if kind in _BASES:
        return s.Refusal(kind.code, message)
    if error.headers is not None or error.details is not None:
        raise TypeError(
            f"check(cond, {kind.__name__}(...)) keeps a constant status, code and text. Leave out headers and details"
        )
    # The app has checked status and code of every error class when it was made.
    coded = f"{kind.status}:{kind.code}:{kind.__module__}.{kind.__qualname__}"
    errors._CHECKED[coded, message] = error
    return s.Refusal(coded, message)


def own_checks(plan: Any) -> tuple[type, ...]:
    """The classes of its own that the checks of a plan raise."""
    return tuple(
        type(errors._CHECKED[step.refusal.code, step.refusal.message])
        for step in plan.steps
        if isinstance(step, s.Check) and ":" in step.refusal.code
    )


def _tenant_of(model: type) -> str | None:
    return decl_of(model).tenant
