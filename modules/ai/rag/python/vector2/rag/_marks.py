"""`@rag` and `@cag`: a method with an empty body becomes a POST route that answers
from one source. The whole answer is made by the module (`rag.answer/1`)."""

import dis
import inspect
from collections.abc import Callable
from datetime import date
from typing import get_type_hints

from vector2 import Inject, StartupError, _engine, _loop, command
from vector2.rag._types import Answer, Question, Source, Usage


async def _reference(self, question: str) -> None:
    """A body that is only a docstring, `...`, `pass` or `return None` compiles to this."""


def _code(fn: Callable) -> list[tuple[str, object]]:
    return [(step.opname, step.argval) for step in dis.get_instructions(fn)]


def _check_method(fn: Callable, where: str) -> None:
    """Exactly `async def (self, question: str) -> Answer` with an empty body."""
    if not inspect.iscoroutinefunction(fn):
        raise StartupError(f"{where}: a @rag or @cag method is `async def`")
    parameters = list(inspect.signature(fn).parameters.values())
    if [p.name for p in parameters] != ["self", "question"] or parameters[1].default is not inspect.Parameter.empty:
        raise StartupError(f"{where}: a @rag or @cag method takes exactly (self, question: str)")
    hints = get_type_hints(fn)
    if hints.get("question") is not str or hints.get("return") is not Answer:
        raise StartupError(f"{where}: write `question: str` and return `Answer`")
    if _code(fn) != _code(_reference):
        raise StartupError(f"{where}: a @rag or @cag method has an empty body. Remove the code; "
                           "use `instruct=` for the model.")


def _mark(fn: Callable, rag_type: type, whole: bool, source: str, instruct: str, top_k: int, min_score: float,
          path: str | None, allow: str | None) -> Callable:
    _check_method(fn, fn.__qualname__)

    async def handler(self, body, rag) -> Answer:
        args = (_loop.asker.get(), whole, source, instruct, body.question, top_k, min_score)
        text, cells, found, usage = await _engine.module_ask("rag.answer/1", args, None, "")
        sources = tuple(Source(d, i, s, v, date.fromisoformat(day)) for d, i, s, v, day in cells)
        return Answer(text, sources, found, Usage(*usage))

    handler.__name__, handler.__qualname__, handler.__doc__ = fn.__name__, fn.__qualname__, fn.__doc__
    handler.__module__ = fn.__module__
    handler.__annotations__ = {"body": Question, "rag": Inject[rag_type], "return": Answer}
    return command(path=path, allow=allow)(handler)


def rag[F: Callable](source: str, *, instruct: str, top_k: int = 5, min_score: float = 0.2,
                     path: str | None = None, allow: str | None = None) -> Callable[[F], F]:
    """Answers from the closest chunks of one source. The model sees only those.

    `instruct` is the model's task, 1 to 4096 bytes; it is never published. `top_k` is from 1 to 20.
    """
    def decorate(fn: F) -> F:
        from vector2.rag import Rag

        return _mark(fn, Rag, False, source, instruct, top_k, float(min_score), path, allow)

    return decorate


def cag[F: Callable](source: str, *, instruct: str, path: str | None = None,
                     allow: str | None = None) -> Callable[[F], F]:
    """Answers from every chunk of one small source, sent in a fixed order with a cache breakpoint.

    Use it when the whole source fits `[rag] max_input` with the instruction and question. Otherwise use `@rag`.
    """
    def decorate(fn: F) -> F:
        from vector2.rag import Rag

        return _mark(fn, Rag, True, source, instruct, 5, 0.0, path, allow)

    return decorate
