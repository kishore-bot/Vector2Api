"""The recording of one trace. Words write their steps here, and nothing else
keeps state while an `@db` function runs at startup. The stack lets one trace
inline another `@db` method of the same class."""

import contextlib
from collections.abc import Iterator, Mapping
from typing import Any


class TraceError(BaseException):
    """A stand-in was asked for a value of the request. It is a BaseException, so
    `except Exception` in user code cannot hide it. `rule` names the trap."""

    def __init__(self, rule: str, reason: str) -> None:
        super().__init__(reason)
        self.rule = rule
        self.reason = reason


class Recorder:
    """The steps of one trace, in written order. `iterated` is set by a list
    argument that a comprehension in `add(...)` loops over; `add` takes it."""

    __slots__ = ("steps", "iterated", "names")

    def __init__(self, names: Mapping[str, Any]) -> None:
        # The names of the file of the traced function, where `group` looks for its model.
        self.names = names
        self.steps: list[Any] = []
        self.iterated: Any = None

    def add(self, step: Any) -> int:
        self.steps.append(step)
        return len(self.steps) - 1


_stack: list[Recorder] = []


@contextlib.contextmanager
def recording(names: Mapping[str, Any]) -> Iterator[Recorder]:
    recorder = Recorder(names)
    _stack.append(recorder)
    try:
        yield recorder
    finally:
        _stack.pop()


def active() -> bool:
    return bool(_stack)


def current(word: str) -> Recorder:
    if not _stack:
        raise RuntimeError(
            f"{word}() works only inside an @db function. Call the @db function, which runs once at startup."
        )
    return _stack[-1]
