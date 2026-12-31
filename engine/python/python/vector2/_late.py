"""What waits for a start: the hooks of the app, and the objects with `lazy=True`,
which are filled before the first call that can reach them. Which ones a call
reaches, and the pause after a failure, is `Gate` of the engine."""

import asyncio
import contextlib
import contextvars
import logging

from vector2 import _rights
from vector2._engine import StartupError

log = logging.getLogger("vector2")


async def ready(late):
    """Waits until the lazy objects of this call are there. The first call starts the
    work, the others wait for the same; one that is given up does not stop it."""
    while (step := late.next()) is not None:
        task = late.task(step)
        if task is None:
            # An empty context: nothing of the request that came first gets in.
            task = asyncio.get_running_loop().create_task(_fill(late, step), context=contextvars.Context())
            late.began(step, task)
        await asyncio.shield(task)


async def _fill(late, step):
    try:
        # The app's own work, as at the start.
        with _rights.owned():
            for name, timeout, call in late.fill(step):
                try:
                    async with asyncio.timeout(timeout) as limit:
                        await call()
                except TimeoutError as error:
                    if not limit.expired():
                        raise
                    raise TimeoutError(f"{name} did not finish within {timeout:g}s") from error
        late.filled(step)
    except asyncio.CancelledError:
        late.failed(step)
        raise
    except Exception:
        name, pause = late.failed(step)
        log.exception("%s has lazy=True and could not be made. The calls that need it get 503; next try in %gs",
                      name, pause)


async def _given_up(tasks):
    """The app stops: what is being made is not needed any more."""
    for task in tasks:
        task.cancel()
    if tasks:
        await asyncio.wait(tasks)


@contextlib.asynccontextmanager
async def hooks(hooks, late):
    """Runs the start hooks in order, and the stop hooks in reverse. When a start
    hook fails, only what was made before it gets its stop hooks. `late`: the lazy
    objects, whose start hooks run when they are filled."""
    ready = float("inf")
    try:
        for step, name, starts, timeout, call in hooks:
            if not starts or late is not None and late.empty(step):
                continue
            try:
                async with asyncio.timeout(timeout):
                    with _rights.owned():
                        await call()
            except TimeoutError as error:
                ready = step
                raise StartupError(f"{name} did not finish starting within {timeout:g}s. "
                                   "Make it faster or raise its timeout in @on_start.") from error
            except Exception as error:
                ready = step
                raise StartupError(f"{name} failed while starting: {error}") from error
            except BaseException:
                # Ctrl+C in this hook: what comes after it was never started.
                ready = step
                raise
        yield
    finally:
        if late is not None:
            await _given_up(late.tasks())
        for step, name, starts, timeout, call in reversed(hooks):
            if starts or step >= ready or late is not None and late.empty(step):
                continue
            try:
                async with asyncio.timeout(timeout):
                    with _rights.owned():
                        await call()
            except TimeoutError:
                log.error("%s did not finish stopping within %gs and was cut off", name, timeout)
            except Exception:
                log.error("%s failed while stopping", name, exc_info=True)
