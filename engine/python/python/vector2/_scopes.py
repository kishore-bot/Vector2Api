"""Around one handler: the guards, the arounds, and `together`. Python, because
only Python can wait."""

import asyncio
import contextlib
import contextvars
import functools
import inspect
import logging
from collections.abc import AsyncIterator, Awaitable
from typing import overload

from vector2._engine import pool_run
from vector2.errors import DeadlineExceeded, Forbidden, VectorError

log = logging.getLogger("vector2")

# True in the calls of `together`, where a command of a contract is refused.
gathering = contextvars.ContextVar("vector2_gathering", default=False)


async def allowed(guards, call, scopes, tenant, rights):
    """Asks every guard. Only `True` is a yes. `scopes` are what modules put around
    a handler, for guards that reach one: they read the data of the tenant in a
    scope that cannot write and ends before the handler's."""
    async with contextlib.AsyncExitStack() as stack:
        for enter in scopes:
            await stack.enter_async_context(enter(tenant, False, rights))
        for allow in guards:
            try:
                answer = allow(call)
                if inspect.isawaitable(answer):
                    answer = await answer
            except VectorError:
                raise
            except Exception:
                log.exception("a guard of %s failed, so it says no", call.handler)
                raise Forbidden("you may not do this") from None
            if answer is not True:
                raise Forbidden("you may not do this")
        return
    # Only reached when a scope kept the refusal to itself.
    raise Forbidden("you may not do this")


async def plain(steps, scope):
    """A request with nothing to stack (`Steps.plain`): the handler in the one scope
    of the modules, with the rules of the route before it."""
    # Makes the values of the request: none of them waits.
    steps.advance()
    done = False
    async with scope:
        if (check := steps.rules()) is not None:
            await check
        result = steps.run()
        if steps.is_async:
            result = await result
        done = True
    if not done:
        raise RuntimeError(f"a module swallowed an error of {steps.name}. It must raise it again.")
    return result


class surrounded:
    """One `@around`. An error of the handler stays an error, also when the
    around catches it, so the transaction is never committed after one. A class:
    two generators of `contextlib` for each request cost more."""

    __slots__ = ("_steps",)

    def __init__(self, method, call):
        self._steps = method(call)

    async def __aenter__(self):
        try:
            await anext(self._steps)
        except StopAsyncIteration:
            raise RuntimeError("an @around ended before its `yield`") from None

    async def __aexit__(self, kind, error, trace):
        steps = self._steps
        try:
            if error is None:
                await anext(steps)
            else:
                await steps.athrow(error)
        except StopAsyncIteration:
            # The end. An error that the around kept to itself goes on.
            return False
        except BaseException as raised:
            # Python turns a StopIteration that leaves a generator into a RuntimeError.
            if raised is error or (isinstance(error, StopIteration | StopAsyncIteration) and raised.__cause__ is error):
                error.__traceback__ = trace
                return False
            raise
        try:
            raise RuntimeError("an @around has more than one `yield`")
        finally:
            await steps.aclose()


@overload
async def together[A](a: Awaitable[A], /, *, seconds: float | None = None) -> tuple[A]: ...
@overload
async def together[A, B](a: Awaitable[A], b: Awaitable[B], /, *, seconds: float | None = None) -> tuple[A, B]: ...
@overload
async def together[A, B, C](
    a: Awaitable[A], b: Awaitable[B], c: Awaitable[C], /, *, seconds: float | None = None,
) -> tuple[A, B, C]: ...
@overload
async def together[A, B, C, D](
    a: Awaitable[A], b: Awaitable[B], c: Awaitable[C], d: Awaitable[D], /, *, seconds: float | None = None,
) -> tuple[A, B, C, D]: ...
@overload
async def together[A, B, C, D, E](
    a: Awaitable[A], b: Awaitable[B], c: Awaitable[C], d: Awaitable[D], e: Awaitable[E], /, *,
    seconds: float | None = None,
) -> tuple[A, B, C, D, E]: ...
@overload
async def together[T](*calls: Awaitable[T], seconds: float | None = None) -> tuple[T, ...]: ...
async def together(*calls, seconds=None):
    """Runs reads at the same time and gives their results in the order written:

        price, stock = await together(self.payments.price(1), self.repo.stock(1))

    The first error cancels the others and is raised as it is. `seconds` is one
    time limit for all of them, inside the deadline of the request. It takes
    `@query` calls of contracts and `@db` reads; a `@command` of a contract is
    refused. In a `@command` the `@db` calls of one database run one after the
    other, in its one transaction.
    """
    token = gathering.set(True)
    limit = asyncio.timeout(seconds)
    try:
        async with limit:
            async with asyncio.TaskGroup() as group:
                tasks = [group.create_task(_result(call)) for call in calls]
    except BaseExceptionGroup as errors:
        # The one that failed first. The others were cancelled because of it.
        raise errors.exceptions[0] from None
    except TimeoutError as error:
        if not limit.expired():
            raise
        raise DeadlineExceeded(f"together() took longer than {seconds}s") from error
    finally:
        gathering.reset(token)
        for call in calls:
            # One that was cancelled before it began.
            if inspect.iscoroutine(call):
                call.close()
    return tuple(task.result() for task in tasks)


async def _result(call):
    return await call


class Reads:
    """What `scope()` gives: it starts reads that end with the block."""

    __slots__ = ("_group",)

    def __init__(self, group: asyncio.TaskGroup) -> None:
        self._group = group

    def start[T](self, call: Awaitable[T], /) -> asyncio.Task[T]:
        """Starts the call at once. `await` it in the block, or take `.result()` after it."""
        context = contextvars.copy_context()
        # Only what is started may not write; the block itself may.
        context.run(gathering.set, True)
        work = _result(call)
        try:
            return self._group.create_task(work, context=context)
        except BaseException:
            # The block has ended, or an error is ending it.
            work.close()
            if inspect.iscoroutine(call):
                call.close()
            raise


@contextlib.asynccontextmanager
async def scope(*, seconds: float | None = None) -> AsyncIterator[Reads]:
    """Reads that need each other, side by side, with one end and one time limit:

        async with scope(seconds=5) as reads:
            user = reads.start(self.users.one(id))
            news = reads.start(self.news.latest())
            orders = reads.start(self.orders.of(await user))
        return Page(user.result(), news.result(), orders.result())

    Nothing goes on after the block: it waits for all of them. The first error, of a
    read or of the block, cancels the others and is raised as it is. What is started
    only reads, as in `together`; a write stands in the block itself, with `await`.
    """
    limit = asyncio.timeout(seconds)
    try:
        async with limit:
            async with asyncio.TaskGroup() as group:
                yield Reads(group)
    except BaseExceptionGroup as errors:
        # The one that failed first. The others were cancelled because of it.
        raise errors.exceptions[0] from None
    except TimeoutError as error:
        if not limit.expired():
            raise
        raise DeadlineExceeded(f"scope() took longer than {seconds}s") from error


def in_pool(pool, function):
    """What stands in place of a method with `@on(...)`: it waits for the thread."""
    @functools.wraps(function)
    async def run(*args, **kwargs):
        return await pool_run(pool, function, args, kwargs or None)

    return run
