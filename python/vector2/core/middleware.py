"""Middleware: `@before` and `@after` hooks around queries, commands and streams.

Scope comes from where a hook is placed:
- `App(..., middleware=[...])`: every operation of the app (outermost),
- `@before(hook)` or `@after(hook)` above a unit class: every operation of that unit,
- the same decorator above one `@query`, `@command` or `@stream` method (innermost).

Before hooks run in that order, outside in. After hooks run in reverse. A hook
is `async def`. A before hook that raises stops the operation: the handler does
not run, and every after hook sees the error. An after hook sees
`outcome.result` or `outcome.error`, may change either, and an error it raises
replaces the one before it. Middleware costs nothing when none is registered:
the engine calls the handler directly."""

import inspect
from collections.abc import Awaitable, Callable, Iterable
from dataclasses import dataclass, field, replace
from typing import Any, Literal

from vector2.core.errors import StartupError
from vector2.core.plan import Operation
from vector2.core.reply import Reply
from vector2.core.unit import OPERATION_MARK, Caller

MIDDLEWARE = "__vector_middleware__"


@dataclass(frozen=True, slots=True)
class Call:
    """What a hook knows about one call. `caller` is None for a public operation."""

    operation: str
    caller: Caller | None


@dataclass(slots=True)
class Outcome:
    """What an after hook sees. Set `error` to None to turn a failure into a result."""

    result: Any = None
    error: BaseException | None = None


@dataclass(frozen=True, slots=True)
class Middleware:
    """A `before` or `after` hook. Make one with `before(hook)` or `after(hook)`.
    Call it with a unit class or a method to place it there."""

    kind: Literal["before", "after"]
    hook: Callable[..., Awaitable[None]] = field(compare=False)

    def __call__(self, target: Any) -> Any:
        if not (inspect.isclass(target) or inspect.isfunction(target)):
            raise TypeError(f"{self.kind}(...) goes above a unit class or an operation method, not {target!r}")
        # Stacked decorators: the one written first runs first, so it goes first.
        setattr(target, MIDDLEWARE, (self, *vars(target).get(MIDDLEWARE, ())))
        return target


def before(hook: Callable[[Call], Awaitable[None]]) -> Middleware:
    """A hook that runs before the operation. Raise to refuse the call."""
    return Middleware("before", _checked(hook, "before"))


def after(hook: Callable[[Call, Outcome], Awaitable[None]]) -> Middleware:
    """A hook that runs after the operation, with its result or its error."""
    return Middleware("after", _checked(hook, "after"))


def _checked(hook: Any, kind: str) -> Any:
    if not inspect.iscoroutinefunction(hook):
        raise TypeError(f"@{kind} needs an async def hook, not {getattr(hook, '__qualname__', hook)!r}")
    return hook


def apply_middleware(operations: list[Operation], graph: Any,
                     global_middleware: Iterable[Middleware] = ()) -> list[Operation]:
    """Wraps each operation that has middleware. Others are returned as they are."""
    global_middleware = tuple(global_middleware)
    for item in global_middleware:
        if not isinstance(item, Middleware):
            raise StartupError("App(middleware=...) takes before(...) and after(...) values only.")
    owners = {cls.__name__: cls for cls in graph.units}
    _refuse_stray_marks(graph)
    result = []
    for operation in operations:
        owner_name, method = operation.name.rsplit(".", 1)
        cls = owners[owner_name]
        own = _own_middleware(cls, method)
        chain = (*global_middleware, *_middleware_of(cls), *own)
        if not chain:
            result.append(operation)
            continue
        if operation.page is not None:
            raise StartupError(
                f"{operation.name} is a native page, which runs without Python, so middleware cannot "
                "wrap it. Write a @query method instead, or remove the middleware."
            )
        befores = tuple(item.hook for item in chain if item.kind == "before")
        afters = tuple(item.hook for item in reversed(chain) if item.kind == "after")
        labels = tuple(f"{item.kind} {item.hook.__name__}" for item in chain)
        wrapped = _wrap(operation.name, operation.call, befores, afters, operation.fresh)
        # An after hook may return a Reply, so the engine checks for one.
        result.append(replace(operation, call=wrapped, is_async=True, middleware=labels, reply_type=Reply))
    return result


def _middleware_of(cls: type) -> tuple[Middleware, ...]:
    return tuple(vars(cls).get(MIDDLEWARE, ()))


def _own_middleware(cls: type, method: str) -> tuple[Middleware, ...]:
    member = inspect.getattr_static(cls, method)
    return tuple(getattr(getattr(member, "__func__", member), MIDDLEWARE, ()))


def _refuse_stray_marks(graph: Any) -> None:
    for cls in graph.units:
        for name, member in vars(cls).items():
            function = getattr(member, "__func__", member)
            if getattr(function, MIDDLEWARE, None) and not hasattr(function, OPERATION_MARK):
                raise StartupError(
                    f"{cls.__name__}.{name} has @before or @after, but it is not an operation. "
                    "Put the decorator above @query, @command or @stream."
                )


def _wrap(name: str, inner: Callable[..., Any], befores: tuple, afters: tuple, fresh: bool) -> Callable[..., Any]:
    async def run(*args: Any) -> Any:
        call = Call(name, _caller_of(args, fresh))
        outcome = Outcome()
        try:
            for hook in befores:
                await hook(call)
            pending = inner(*args)
            outcome.result = await pending if inspect.isawaitable(pending) else pending
        except BaseException as error:
            # Includes cancellation: the after hooks still run, then it is raised again.
            outcome.error = error
        for hook in afters:
            try:
                await hook(call, outcome)
            except BaseException as error:
                outcome.result = None
                outcome.error = error
        if outcome.error is not None:
            raise outcome.error
        return outcome.result

    return run


def _caller_of(args: tuple, fresh: bool) -> Caller | None:
    """A command gets one `Again`, which knows the caller of the request. Other
    operations get the caller among their arguments."""
    if fresh:
        return args[0].caller
    return next((arg for arg in args if type(arg) is Caller), None)
