"""Structured concurrency: children never outlive the scope that started them."""

import asyncio
import re
from collections.abc import Callable, Coroutine
from contextvars import ContextVar
from typing import Any

from vector2.core.errors import DeadlineExceeded, ScopeError

# Absolute loop time when the surrounding scopes end.
_deadline: ContextVar[float | None] = ContextVar("vector2_deadline", default=None)

_UNITS = {"ms": 0.001, "s": 1.0, "m": 60.0, "h": 3600.0}


def seconds(value: str | float) -> float:
    """`"250ms"`, `"2s"`, `"1.5m"`, `"1h"` or a number of seconds."""
    if isinstance(value, str):
        match = re.fullmatch(r"(\d+(?:\.\d+)?)(ms|s|m|h)", value)
        if not match:
            raise ValueError(f"{value!r} is not a duration. Use a form like '250ms' or '2s'.")
        return float(match[1]) * _UNITS[match[2]]
    if not value >= 0:
        raise ValueError(f"{value!r} is not a duration of 0 or more seconds")
    return float(value)


async def shield[T](work: Coroutine[Any, Any, T], limit: str | float = "2s") -> T:
    """Finishes short cleanup work even when the caller gets cancelled meanwhile.

    The cancellation goes on after the work. `limit` is the most time the work
    can take. Surrounding deadlines do not count, because they may be over.
    """

    async def run() -> T:
        _deadline.set(None)
        async with asyncio.timeout(seconds(limit)):
            return await work

    task = asyncio.create_task(run())
    cancelled = None
    while not task.done():
        try:
            await asyncio.wait([task])
        except asyncio.CancelledError as e:
            cancelled = e
    if cancelled is not None:
        raise cancelled from (None if task.cancelled() else task.exception())
    return task.result()


class Handle[T]:
    """Result of a child, available when the child has ended."""

    __slots__ = ("_task",)

    def __init__(self, task: asyncio.Task[T]):
        self._task = task

    @property
    def value(self) -> T:
        """The result. Raises what the child raised."""
        if not self._task.done():
            raise RuntimeError("the child is still running. Read .value after the scope ends.")
        return self._task.result()

    @property
    def error(self) -> BaseException | None:
        """What the child raised, or None."""
        if not self._task.done():
            raise RuntimeError("the child is still running. Read .error after the scope ends.")
        if self._task.cancelled():
            return asyncio.CancelledError()
        return self._task.exception()

    async def result(self) -> T:
        """Waits for the child inside the scope."""
        await asyncio.wait([self._task])
        return self._task.result()


class scope:
    """Runs children together and waits for all of them.

        async with scope(deadline="2s") as s:
            order = s.start(load_order(id))
            mails = s.start(load_mails(id))
        return Summary(order.value, mails.value)

    When a child fails, the others are cancelled and the error is raised here.
    Several errors are raised together as `ScopeError`. With `isolate=True` a
    failure stays in its handle and the others go on. A scope never gets more
    time than the scope around it.
    """

    def __init__(self, *, deadline: str | float | None = None, isolate: bool = False):
        self._limit = None if deadline is None else seconds(deadline)
        self._isolate = isolate
        self._children: set[asyncio.Task] = set()
        self._errors: list[BaseException] = []
        self._owner: asyncio.Task | None = None
        self._ending = False
        # Run when the body ends, before the children are waited for (see flow.share).
        self._closers: list[Callable[[], None]] = []
        # True after we cancelled the owner because of a failure.
        self._interrupted = False

    async def __aenter__(self) -> "scope":
        if self._owner is not None:
            raise RuntimeError("a scope can be used only once")
        owner = asyncio.current_task()
        if owner is None:
            raise RuntimeError("scope() works only inside async code")
        self._owner = owner
        outer = _deadline.get()
        when = outer
        if self._limit is not None:
            own = asyncio.get_running_loop().time() + self._limit
            when = own if outer is None else min(own, outer)
        self._token = _deadline.set(when)
        self._timeout = asyncio.timeout_at(when if self._limit is not None else None)
        await self._timeout.__aenter__()
        return self

    def start[T](self, work: Coroutine[Any, Any, T]) -> Handle[T]:
        """Starts a child. It runs until its first wait right away."""
        if self._owner is None or self._ending:
            work.close()
            raise RuntimeError("this scope is not open")
        task = asyncio.Task(work, loop=asyncio.get_running_loop(), eager_start=True)
        if task.done():
            self._ended(task)
        else:
            self._children.add(task)
            task.add_done_callback(self._ended)
            if self._errors:
                # The scope has already failed, so a late child has no purpose.
                task.cancel()
        return Handle(task)

    def cancel(self) -> None:
        """Cancels every child that is still running."""
        for task in list(self._children):
            task.cancel()

    def _ended(self, task: asyncio.Task) -> None:
        self._children.discard(task)
        if task.cancelled():
            return
        error = task.exception()
        if error is None or (self._isolate and isinstance(error, Exception)):
            return
        self._errors.append(error)
        self.cancel()
        # Stops the body of the scope at its next wait.
        if not self._ending and not self._interrupted:
            self._interrupted = True
            self._owner.cancel()

    async def __aexit__(self, _type, error: BaseException | None, _tb) -> bool:
        self._ending = True
        for close in self._closers:
            close()
        raised = error
        _deadline.reset(self._token)
        if self._interrupted:
            # Our own cancel, not one from outside. If both came, the outer one
            # wins and stays pending.
            if self._owner.uncancel() == 0 and isinstance(error, asyncio.CancelledError):
                error = None
        if error is not None:
            self.cancel()
        while self._children:
            try:
                await asyncio.wait(self._children)
            except asyncio.CancelledError as cancelled:
                error = cancelled
                self.cancel()
        result = self._outcome(error)
        try:
            await self._timeout.__aexit__(type(result) if result else None, result, None)
        except TimeoutError:
            raise DeadlineExceeded("the scope ran out of time") from None
        if result is raised:
            # Nothing went wrong, or Python raises the body's own error again.
            return False
        raise result

    def _outcome(self, error: BaseException | None) -> BaseException | None:
        if isinstance(error, asyncio.CancelledError):
            return error
        errors = self._errors
        if error is not None and error not in errors:
            errors = [error, *errors]
        if len(errors) < 2:
            return errors[0] if errors else None
        fatal = next((e for e in errors if not isinstance(e, Exception)), None)
        return fatal or ScopeError("several parts of a scope failed", errors)
