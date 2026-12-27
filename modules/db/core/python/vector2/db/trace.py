"""Traces one `@db` function once, at startup, and turns the result into a `Plan`.
The source check runs first. Then the function runs with stand-ins for its
arguments: each word records its step, and the returned value becomes the answer."""

import dataclasses
import inspect
import traceback
import typing
from collections.abc import Callable, Mapping
from typing import Any

from vector2.db import source, steps as s
from vector2.db.column import Arith, Column, Sort
from vector2.db.conditions import Condition, SubFind
from vector2.db.kinds import unwrap_hint
from vector2.db.messages import traced
from vector2.db.model import Model
from vector2.db.recorder import TraceError, recording
from vector2.db.results import Page
from vector2.db.standins import (
    GroupRef, PageRef, RowsRef, RowStand, SelfStand, Stand, ViewStand, make_stand, plain,
)
from vector2.db.values import Arg
from vector2.errors import StartupError

# What to write instead, per rule of a stand-in refusal (the rule names are in traps.md).
_INSTEAD = {
    "plan-bool": "check(...) for an error, where=[...] for a filter, & | ~ for conditions",
    "plan-loop": "find(...) for rows, or add([X(...) for n in new.ids]) over a list argument",
    "plan-len": "a fixed value, or a list in add([...])",
    "plan-hash": "a list or a field, not a dict key",
    "plan-convert": "keep the value as it is, or use a word",
    "plan-format": "keep the text constant, and put values in fields",
    "plan-compare": "compare a field of the row, such as project.id",
    "plan-self": "pass the value as an argument, or use a module constant",
}


def trace(function: Callable[..., Any], methods: Mapping[str, Callable[..., Any]]) -> s.Plan:
    """The plan of `function`, a method of a class. `methods` are the `@db` functions of
    the same class and database (raw, by name), which the function may call as `self.name(...)`."""
    where = _place(function)
    source.check(function, frozenset(methods))
    hints = typing.get_type_hints(function, include_extras=True)
    parameters = list(inspect.signature(function).parameters.values())[1:]
    specs: list[s.ArgSpec] = []
    stands: list[Any] = []
    for index, parameter in enumerate(parameters):
        if parameter.name not in hints:
            raise StartupError(f"{where}: {parameter.name} needs a type, such as {parameter.name}: int")
        hint = hints[parameter.name]
        specs.append(s.ArgSpec(parameter.name, hint))
        stands.append(make_stand(hint, _argument(index), ()))
    with recording(function.__globals__) as recorder:
        try:
            result = _call(function, methods, tuple(stands), {}, (function.__name__,))
        except TraceError as error:
            line = _where(function, error)
            raise StartupError(traced(line, error.reason, _INSTEAD.get(error.rule, "a word"), error.rule)) from None
        except StartupError:
            raise
        except Exception as error:
            raise StartupError(traced(_where(function, error), str(error), "see the message above", "plan-trace")) from None
    if "return" not in hints:
        raise StartupError(traced(where, "the @db function needs a return annotation, such as -> Task or -> list[Task].",
                                  "annotate the return with the type of the answer", "plan-answer"))
    answer = _answer(result, where)
    _fits(hints["return"], result, where)
    writes = any(isinstance(step, s.Add | s.Change | s.Put | s.Remove | s.Save | s.SetMany) for step in recorder.steps)
    return s.Plan(function.__qualname__, tuple(specs), tuple(recorder.steps), answer, writes)


def _argument(index: int) -> Callable[[tuple[int, ...]], Arg]:
    return lambda path: Arg(index, path)


def _call(function: Callable[..., Any], methods: Mapping[str, Callable[..., Any]], args: tuple[Any, ...],
          kwargs: dict[str, Any], trail: tuple[str, ...]) -> Any:
    """Runs a function with `self` for its own `self.name(...)` calls. Each call is traced inline."""

    def inline(name: str, call_args: tuple[Any, ...], call_kwargs: dict[str, Any]) -> Any:
        if name in trail:
            raise StartupError(f"recursion in a plan: {' -> '.join((*trail, name))}")
        # The inlined function is checked like the outer one: its own traps count too.
        source.check(methods[name], frozenset(methods))
        return _call(methods[name], methods, call_args, call_kwargs, (*trail, name))

    return function(SelfStand(frozenset(methods), inline), *args, **kwargs)


def _answer(value: Any, where: str) -> s.Answer:
    """The answer of the function: a row, rows, a page, groups, a number, or a result class of those."""
    if value is None:
        return s.Nothing()
    if isinstance(value, Condition | SubFind | Arith | Sort | Column):
        raise StartupError(traced(where, f"the function returns {type(value).__name__}, a condition or a column, not a result.",
                                  "return a row, rows, a page, a group result, a result class, or a number", "plan-answer"))
    if isinstance(value, PageRef):
        paged = value._into
        names = _names(value._model) if paged is None else _names(paged.view)
        return s.Paged(value._step, value._model, names, paged)
    if isinstance(value, RowStand | RowsRef):
        names = _names(value._into or value._model)
        return s.Rows(value._step, value._model, names, isinstance(value, RowStand), value._into)
    if isinstance(value, ViewStand):
        return s.Object(value._cls, value._parts)
    if isinstance(value, GroupRef):
        return s.Grouped(value._step, value._names)
    if isinstance(value, Stand):
        return s.Scalar(value._v)
    if isinstance(value, Model):
        raise StartupError(traced(where, f"the function returns a {type(value).__name__} object, not a row of the database.",
                                  "return add(...), get(...), or a result class", "plan-answer"))
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        parts = tuple((found.name, _answer(getattr(value, found.name), where)) for found in dataclasses.fields(value))
        return s.Object(type(value), parts)
    if value is None or isinstance(value, bool | int | float | str | tuple | list):
        return s.Scalar(plain(value))
    raise StartupError(traced(where, f"the function returns {type(value).__name__}, which a plan cannot answer.",
                              "a result class, a model row, a list, a page, or a number", "plan-answer"))


def _fits(hint: Any, value: Any, where: str) -> None:
    """The return annotation must name the type that the answer gives. A mismatch is refused."""
    base, nullable = unwrap_hint(hint)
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
    elif dataclasses.is_dataclass(value) and not isinstance(value, type):
        ok = base is type(value)
        if ok:
            hints = typing.get_type_hints(type(value), include_extras=True)
            for found in dataclasses.fields(value):
                _fits(hints[found.name], getattr(value, found.name), where)
    else:
        ok = not _is_row_type(base)
    if not ok:
        name = getattr(base, "__name__", repr(base))
        raise StartupError(traced(
            where, f"the function is annotated {name}, but its answer is {type(value).__name__}.",
            "annotate with the type of the answer: a model, list[Model], Page[Model], a result class, list[Result], or the type of the number",
            "plan-answer",
        ))


def _is_row_type(base: Any) -> bool:
    if isinstance(base, type) and (issubclass(base, Model) or dataclasses.is_dataclass(base)):
        return True
    origin = typing.get_origin(base)
    if origin is Page:
        return True
    return origin is list and isinstance(typing.get_args(base)[0], type) and issubclass(typing.get_args(base)[0], Model)


def _names(model: type) -> tuple[str, ...]:
    return tuple(found.name for found in dataclasses.fields(model))


def _place(function: Callable[..., Any]) -> str:
    path = inspect.getsourcefile(function) or "?"
    return f"{path}:{function.__code__.co_firstlineno} in {function.__qualname__}"


def _where(function: Callable[..., Any], error: BaseException) -> str:
    """The file and line of the function where the error happened."""
    code = function.__code__
    for frame in reversed(traceback.extract_tb(error.__traceback__)):
        if frame.filename == code.co_filename:
            return f"{frame.filename}:{frame.lineno} in {function.__qualname__}"
    return _place(function)
