"""Traces one `@db` function once, at startup, and turns the result into a `Plan`.
The source check runs first. Then the function runs with stand-ins for its
arguments: each word records its step, and the returned value becomes the answer."""

import inspect
import traceback
import typing
from collections.abc import Callable, Mapping
from typing import Any

from vector2.db import source, steps as s
from vector2.db.answer import answer_of
from vector2.db.messages import traced
from vector2.db.recorder import TraceError, recording
from vector2.db.standins import SelfStand, make_stand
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
# For a word that was called in a way that Python itself refuses.
_CALL = "the word with what it takes, such as find(Task, where=[Task.id == id]) or remove(Task, where=[Task.id == id])"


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
            instead = _CALL if "argument" in str(error) else "the line above without that mistake"
            raise StartupError(traced(_where(function, error), str(error), instead, "plan-trace")) from None
    if "return" not in hints:
        raise StartupError(traced(where, "the @db function needs a return annotation, such as -> Task or -> list[Task].",
                                  "annotate the return with the type of the answer", "plan-answer"))
    answer = answer_of(function, result, hints["return"])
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
