"""The part of `@state` that has to be Python: waiting. The keys, the readers and
the values are classes of the engine."""

import asyncio
import contextlib
import contextvars
import logging

from vector2 import _loop, _rights
from vector2._flows import scope as sending
from vector2.errors import DeadlineExceeded

log = logging.getLogger("vector2")

# How long cancelled computations may clean up.
_CLEANUP = 5
# Kept so that no task is collected while it runs.
_tasks: dict = {}


def start(run):
    """One computation for all readers of a key. It starts with an empty context:
    nothing of the request of its first reader goes with it."""
    task = asyncio.get_running_loop().create_task(_follow(run), context=contextvars.Context())
    _tasks[task] = run
    task.add_done_callback(_tasks.pop)


def ended(task):
    """The engine calls this when nobody reads the key any more."""
    task.cancel()


async def stop():
    """At the stop of the app, before the providers and modules close. Its own
    computations only: another app of this process goes on."""
    if mine := [task for task, run in _tasks.items() if run.closed]:
        for task in mine:
            task.cancel()
        await asyncio.wait(mine, timeout=_CLEANUP)


async def _follow(run):
    loop = asyncio.get_running_loop()
    # From now on the last reader that leaves cancels this task, also in a run.
    run.watch()
    try:
        while run.begin():
            started = loop.time()
            run.give(await _computed(run))
            await asyncio.sleep(max(0.0, started + run.at_most - loop.time()))
            while (wait := run.changed()) is not True and wait is not False:
                await wait
            if not wait:
                return
    except Exception as error:
        log.error("a @state computation failed", exc_info=error)
        run.fail(error)
    finally:
        run.close()


async def _computed(run):
    """One run of the method, as a read of its tenant."""
    sending.set(run.scope())
    holder = run.asker()
    _loop.asker.set(holder)
    tenant = [run.tenant]
    _loop.running.set(tenant)
    # One run for many readers, so no caller: a ruled model is an error here.
    rights = _rights.no_caller(run.name)
    box = [rights]
    _rights.current.set(box)
    limit = asyncio.timeout(run.deadline)
    try:
        async with limit:
            async with contextlib.AsyncExitStack() as stack:
                for enter in _loop.around:
                    await stack.enter_async_context(enter(run.tenant, False, rights))
                return await run.call()
    except TimeoutError as error:
        # A time limit of the method's own is not this one.
        if not limit.expired():
            raise
        raise DeadlineExceeded(f"a @state run took longer than {run.deadline}s") from error
    finally:
        box[0] = None
        _loop.release(tenant)
        _loop.asker.set(None)
        if holder is not None:
            holder.close()
