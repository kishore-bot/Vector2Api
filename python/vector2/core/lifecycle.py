"""App start and stop hooks: `@on_start` and `@on_stop` on a unit method.

Hooks run in unit order, then method order. Start hooks run after the providers
are open and before the listener. Stop hooks run in reverse, after the server
has drained, and each one has a timeout. A stop hook that fails is logged, and
the others still run."""

import asyncio
import contextlib
import inspect
import logging
from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Any

from vector2.core.errors import StartupError

log = logging.getLogger("vector2")

ON_START = "__vector_on_start__"
ON_STOP = "__vector_on_stop__"
MAX_TIMEOUT = 600


@dataclass(frozen=True, slots=True)
class Hook:
    unit: str
    name: str
    call: Any
    timeout: float


def on_start(fn=None, /, *, timeout: float = 10):
    """Marks an `async def` unit method that runs when the app starts.
    `timeout` is in seconds. If it is missed, startup stops with StartupError."""
    return _mark(fn, ON_START, timeout)


def on_stop(fn=None, /, *, timeout: float = 10):
    """Marks an `async def` unit method that runs when the app stops.
    `timeout` is in seconds. A stop hook that is too slow is cut off and logged."""
    return _mark(fn, ON_STOP, timeout)


def _mark(fn, mark: str, timeout: float):
    if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not 0 < timeout <= MAX_TIMEOUT:
        raise ValueError(f"timeout is a number of seconds from 0 to {MAX_TIMEOUT}, not {timeout!r}")

    def mark_it(target):
        if not inspect.iscoroutinefunction(target):
            raise TypeError(f"{target.__qualname__} must be `async def` to be a start or stop hook")
        setattr(target, mark, float(timeout))
        return target

    return mark_it if fn is None else mark_it(fn)


def hooks_of(graph: Any, mark: str) -> list[Hook]:
    """The hooks marked `mark`, in unit order and then method order, bound to
    their unit instances."""
    found = []
    for cls, node in graph.units.items():
        instance = graph.values[node]
        for name, member in vars(cls).items():
            timeout = getattr(member, mark, None)
            if timeout is None:
                continue
            if not inspect.isfunction(member):
                raise StartupError(f"{cls.__name__}.{name}: a start or stop hook must be a plain method")
            found.append(Hook(cls.__name__, f"{cls.__name__}.{name}", getattr(instance, name), timeout))
    return found


@contextlib.asynccontextmanager
async def running_hooks(graph: Any) -> AsyncIterator[None]:
    """Runs the start hooks, then the body, then the stop hooks in reverse.

    A start hook that fails stops startup with StartupError. The units from
    that one on do not get their stop hooks, because they never started. The
    stop hooks of the units before it still run."""
    names = [cls.__name__ for cls in graph.units]
    stops = hooks_of(graph, ON_STOP)
    ready = set(names)
    try:
        for hook in hooks_of(graph, ON_START):
            try:
                await _start(hook)
            except StartupError:
                ready = set(names[:names.index(hook.unit)])
                raise
        yield
    finally:
        for hook in reversed(stops):
            if hook.unit in ready:
                await _stop(hook)


async def _start(hook: Hook) -> None:
    try:
        async with asyncio.timeout(hook.timeout):
            await hook.call()
    except TimeoutError as error:
        raise StartupError(
            f"{hook.name} did not finish starting within {hook.timeout:g}s. "
            "Make it faster or raise its timeout in @on_start."
        ) from error
    except Exception as error:
        raise StartupError(f"{hook.name} failed while starting: {error}") from error


async def _stop(hook: Hook) -> None:
    try:
        async with asyncio.timeout(hook.timeout):
            await hook.call()
    except TimeoutError:
        log.error("%s did not finish stopping within %gs and was cut off", hook.name, hook.timeout)
    except Exception:
        log.error("%s failed while stopping", hook.name, exc_info=True)
