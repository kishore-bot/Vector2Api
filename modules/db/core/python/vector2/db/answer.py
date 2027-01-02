"""The answer of a `@db` function: what the returned value becomes, and the check
of it against the declared types. A made object may hold other made objects and
lists of them that are written out; each mistake names its line and its field."""

import ast
import dataclasses
import datetime
import inspect
import textwrap
import typing
from collections.abc import Callable
from typing import Any

from vector2.db import steps as s
from vector2.db.column import Arith, Column, Sort
from vector2.db.conditions import Condition, SubFind
from vector2.db.kinds import unwrap_hint
from vector2.db.messages import traced
from vector2.db.model import Model
from vector2.db.values import Counted
from vector2.db.results import Page
from vector2.db.standins import GroupRef, PageRef, RowsRef, RowStand, Stand, ViewStand, plain
from vector2.errors import StartupError

# A list in an answer is written out, so it is short; the depth is of objects in the answer.
MOST_ITEMS = 100
MOST_DEEP = 5
_NO_COUNT = (str, bytes, bool, list, dict, set, tuple, datetime.date, datetime.datetime)

_WRITE = "return a row, rows, a page, a group result, a result class, or a number"

type Path = tuple[str | int, ...]


def answer_of(function: Callable[..., Any], value: Any, hint: Any) -> s.Answer:
    """The answer of `function`, which returned `value` and is annotated `hint`."""
    answer = _answer(function, value, (), 0)
    _fits(function, hint, value, ())
    return answer


def _answer(function: Callable[..., Any], value: Any, path: Path, depth: int) -> s.Answer:
    """A row, rows, a page, groups, a number, a made object or a list of made objects."""
    if value is None:
        return s.Nothing()
    if isinstance(value, Condition | SubFind | Arith | Sort | Column):
        _refuse(function, path, f"the function returns {type(value).__name__}, a condition or a column, not a result.", _WRITE)
    if isinstance(value, PageRef):
        paged = value._into
        names = _names(value._model) if paged is None else _names(paged.view)
        return s.Paged(value._step, value._model, names, paged)
    if isinstance(value, RowStand | RowsRef):
        names = _names(value._into or value._model)
        return s.Rows(value._step, value._model, names, isinstance(value, RowStand), value._into)
    if isinstance(value, ViewStand):
        _deep(function, path, depth)
        return s.Object(value._cls, value._parts)
    if isinstance(value, GroupRef):
        return s.Grouped(value._step, value._names)
    if isinstance(value, Stand):
        return s.Scalar(value._v)
    if isinstance(value, Model):
        _refuse(function, path, f"the function returns a {type(value).__name__} object, not a row of the database.",
                "return add(...), get(...), or a result class")
    if _made(value):
        _deep(function, path, depth)
        parts = tuple(
            (found.name, _answer(function, getattr(value, found.name), (*path, found.name), depth + 1))
            for found in dataclasses.fields(value)
        )
        return s.Object(type(value), parts)
    if isinstance(value, list) and any(_made(item) or isinstance(item, ViewStand) for item in value):
        return _list(function, value, path, depth)
    if isinstance(value, bool | int | float | str | tuple | list):
        try:
            return s.Scalar(plain(value))
        except TypeError as error:
            _refuse(function, path, f"{error}.", "a list of made objects, [X(...), X(...)], or of constants")
    _refuse(function, path, f"the function returns {type(value).__name__}, which a plan cannot answer.",
            "a result class, a model row, a list, a page, or a number")


def _list(function: Callable[..., Any], value: list[Any], path: Path, depth: int) -> s.Answer:
    if len(value) > MOST_ITEMS:
        _refuse(function, path, f"the list {_named(path)} has {len(value)} objects; the most is {MOST_ITEMS}.",
                "group(...) for many numbers")
    for index, item in enumerate(value):
        if not (_made(item) or isinstance(item, ViewStand)) or isinstance(item, Model):
            _refuse(function, (*path, index), f"{_named((*path, index))} is not a made object, but its list holds them.",
                    "a list of made objects only: [X(...), X(...)]")
    return s.ListOf(tuple(_answer(function, item, (*path, index), depth) for index, item in enumerate(value)))


def _made(value: Any) -> bool:
    return dataclasses.is_dataclass(value) and not isinstance(value, type)


def _deep(function: Callable[..., Any], path: Path, depth: int) -> None:
    if depth > MOST_DEEP:
        _refuse(function, path, f"{_named(path)} is an object {depth} deep in the answer; the most is {MOST_DEEP}.",
                "a flatter result class")


def _fits(function: Callable[..., Any], hint: Any, value: Any, path: Path) -> None:
    """The declared type must name what the answer gives. A mismatch is refused."""
    base, nullable = unwrap_hint(hint)
    made = isinstance(value, list) and any(_made(item) or isinstance(item, ViewStand) for item in value)
    if value is None:
        ok = base is type(None) or nullable
    elif isinstance(value, RowStand):
        ok = base is (value._into or value._model)
    elif isinstance(value, ViewStand):
        ok = base is value._cls
    elif isinstance(value, PageRef) and value._into is not None:
        ok = base is value._into.cls
    elif isinstance(value, PageRef):
        ok = typing.get_origin(base) is Page and typing.get_args(base)[0] is value._model
    elif isinstance(value, RowsRef):
        ok = typing.get_origin(base) is list and typing.get_args(base)[0] is (value._into or value._model)
    elif isinstance(value, GroupRef):
        ok = typing.get_origin(base) is list and typing.get_args(base)[0] is value._cls
    elif isinstance(value, Stand) and isinstance(value._v, Counted):
        # Another number class may take it; these never hold a count.
        ok = base not in _NO_COUNT and typing.get_origin(base) not in (list, dict, set, tuple)
    elif _made(value):
        ok = base is type(value)
        if ok:
            hints = typing.get_type_hints(type(value), include_extras=True)
            for found in dataclasses.fields(value):
                _fits(function, hints[found.name], getattr(value, found.name), (*path, found.name))
    elif made:
        ok = typing.get_origin(base) is list
        if ok:
            for index, item in enumerate(value):
                _fits(function, typing.get_args(base)[0], item, (*path, index))
    else:
        ok = not (_is_row_type(base) or (isinstance(value, list | tuple) and value and _is_list_of_objects(base)))
    if ok:
        return
    name = _type_name(base)
    given = _given(value, made)
    if path:
        reason = f"{_named(path)} is declared {name}, but the answer gives {given}."
    else:
        reason = f"the function is annotated {name}, but its answer is {given}."
    instead = ("annotate with the type of the answer: a model, list[Model], Page[Model], a result class, list[Result], "
               "or the type of the number")
    if isinstance(value, RowStand | RowsRef) and value._into is None and name not in _GIVERS:
        instead += ". For some fields of the row give the word a class with into=, such as get(Task, id, into=TaskOut)"
    _refuse(function, path, reason, instead)


# What is annotated as one of these wants no fields of a row.
_GIVERS = ("int", "str", "bool", "float", "None", "NoneType")


def _given(value: Any, made: bool) -> str:
    """What the answer is, in words of the app and not of the plan."""
    if made:
        return "a list"
    if isinstance(value, Stand):
        return "a number"
    if isinstance(value, RowStand):
        return f"a row of {(value._into or value._model).__name__}"
    if isinstance(value, PageRef):
        return f"a page of {value._model.__name__}"
    if isinstance(value, RowsRef):
        return f"rows of {(value._into or value._model).__name__}"
    if isinstance(value, GroupRef | ViewStand):
        return f"{value._cls.__name__}"
    return "None" if value is None else type(value).__name__


def _type_name(base: Any) -> str:
    args = typing.get_args(base)
    if typing.get_origin(base) is list and args:
        return f"list[{_type_name(args[0])}]"
    return getattr(base, "__name__", repr(base))


def _is_row_type(base: Any) -> bool:
    if isinstance(base, type) and (issubclass(base, Model) or dataclasses.is_dataclass(base)):
        return True
    origin = typing.get_origin(base)
    if origin is Page:
        return True
    return origin is list and isinstance(typing.get_args(base)[0], type) and issubclass(typing.get_args(base)[0], Model)


def _is_list_of_objects(base: Any) -> bool:
    return typing.get_origin(base) is list and dataclasses.is_dataclass(unwrap_hint(typing.get_args(base)[0])[0])


def _names(model: type) -> tuple[str, ...]:
    return tuple(found.name for found in dataclasses.fields(model))


def _named(path: Path) -> str:
    """`by_priority[1].open`, or `the answer`."""
    text = "".join(f"[{step}]" if isinstance(step, int) else f".{step}" for step in path)
    return text.removeprefix(".") or "the answer"


def _refuse(function: Callable[..., Any], path: Path, reason: str, instead: str) -> typing.NoReturn:
    raise StartupError(traced(_at(function, path), reason, instead, "plan-answer"))


def _at(function: Callable[..., Any], path: Path) -> str:
    """The file, the line of the field in the `return`, and the function. A field
    that the `return` does not write out gives the line that is nearest to it."""
    file = inspect.getsourcefile(function) or "?"
    first = function.__code__.co_firstlineno
    tree = ast.parse(textwrap.dedent(inspect.getsource(function))).body[0]
    nodes = list(ast.walk(tree))
    returns = [node.value for node in nodes if isinstance(node, ast.Return) and node.value is not None]
    line = 1
    if returns:
        named = {
            node.targets[0].id: node.value
            for node in nodes if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name)
        }
        node: ast.expr | None = returns[-1]
        line = node.lineno
        for step in path:
            for _ in range(len(named)):
                if isinstance(node, ast.Name) and node.id in named:
                    node = named[node.id]
            node = _child(function, node, step)
            if node is None:
                break
            line = node.lineno
    return f"{file}:{first + line - 1} in {function.__qualname__}"


def _child(function: Callable[..., Any], node: ast.expr | None, step: str | int) -> ast.expr | None:
    """The part of a written value: an item of a list, or a field of a made object."""
    if isinstance(step, int):
        if isinstance(node, ast.ListComp):
            return node.elt
        return node.elts[step] if isinstance(node, ast.List) and step < len(node.elts) else None
    if not isinstance(node, ast.Call):
        return None
    for keyword in node.keywords:
        if keyword.arg == step:
            return keyword.value
    cls = function.__globals__.get(node.func.id) if isinstance(node.func, ast.Name) else None
    if dataclasses.is_dataclass(cls):
        names = [found.name for found in dataclasses.fields(cls)]
        if step in names and names.index(step) < len(node.args):
            return node.args[names.index(step)]
    return None
