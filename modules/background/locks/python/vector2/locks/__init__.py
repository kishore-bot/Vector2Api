"""Renewable database locks for application code."""

import asyncio
from dataclasses import dataclass

from vector2 import _loop
from vector2._engine import module_ask
from vector2.errors import Conflict, Invalid


# Releases of locks whose caller left while they were taken: held here until done.
_returning: set = set()


def _keep(work) -> None:
    """Runs `work` although nobody waits for it. Its error is of no use to anybody."""
    done = asyncio.ensure_future(work)
    _returning.add(done)
    done.add_done_callback(lambda one: (_returning.discard(one), one.cancelled() or one.exception()))


class LeaseLost(Conflict):
    """The lease ended before the protected work finished."""

    code = "E_LEASE_LOST"


@dataclass(frozen=True, slots=True)
class Held:
    """The fencing number for this acquisition of the lock."""

    fence: int


class Locks:
    """Inject by type into a unit. Enter the returned context in a signed-in route."""

    def hold(self, name: str, *, seconds: int = 30, wait: int = 0) -> "_Hold":
        """Acquire a lock, waiting up to `wait` seconds if it is held."""
        if type(wait) is not int or not 0 <= wait <= 60:
            raise Invalid("lock wait must be a whole number of seconds from 0 to 60")
        return _Hold(name, seconds, wait)


class _Hold:
    def __init__(self, name: str, seconds: int, wait: int) -> None:
        self._name = name
        self._seconds = seconds
        self._wait = wait
        self._used = False
        self._lost = False
        # Cancellations of the owner that are not ours.
        self._others = 0
        self._owner: asyncio.Task | None = None
        self._watching: asyncio.Task | None = None
        self._values: tuple = ()
        self._until = 0.0

    async def __aenter__(self) -> Held:
        if self._used:
            raise RuntimeError("enter a lock context once")
        self._used = True
        self._owner = asyncio.current_task()
        if self._owner is None:
            raise RuntimeError("enter a lock context from an asyncio task")
        loop = asyncio.get_running_loop()
        started = loop.time()
        who = _loop.asker.get()
        asked = asyncio.ensure_future(module_ask(
            "locks.acquire/1", (who, self._name, self._seconds, self._wait * 1000), None, "",
        ))
        try:
            token, fence, waited_ms = await asyncio.shield(asked)
        except asyncio.CancelledError:
            # The database may take the lock although nobody waits for it any more.
            asked.add_done_callback(lambda done: self._give_back(who, done))
            raise
        except (Conflict, Invalid):
            raise
        except Exception:
            # The database may have taken the lock all the same.
            _keep(module_ask("locks.settle/1", (), None, ""))
            raise
        self._values = (who, self._name, token, fence)
        self._until = started + waited_ms / 1000 + self._seconds
        if loop.time() >= self._until:
            await self._release()
            raise LeaseLost("the lease was lost before the work started")
        self._others = self._owner.cancelling()
        self._watching = asyncio.create_task(self._watch())
        return Held(fence)

    def _give_back(self, who, asked: asyncio.Future) -> None:
        if asked.cancelled():
            return
        if error := asked.exception():
            if not isinstance(error, Conflict | Invalid):
                _keep(module_ask("locks.settle/1", (), None, ""))
            return
        token, fence, _ = asked.result()
        self._values = (who, self._name, token, fence)
        _keep(self._release())

    async def _watch(self) -> None:
        loop = asyncio.get_running_loop()
        try:
            while True:
                delay = self._until - loop.time() - self._seconds * 2 / 3
                await asyncio.sleep(max(0, delay))
                started = loop.time()
                if started >= self._until:
                    break
                async with asyncio.timeout_at(self._until):
                    live = await module_ask("locks.renew/1", (*self._values, self._seconds), None, "")
                if not live or loop.time() >= self._until:
                    break
                self._until = started + self._seconds
        except Exception:
            # Without a confirmed renewal the caller must stop its work.
            pass
        self._lost = True
        if self._owner is not None:
            self._owner.cancel("the lease of a lock was lost")

    async def _release(self) -> bool:
        try:
            async with asyncio.timeout(min(2, self._seconds / 3)):
                return await module_ask("locks.release/1", self._values, None, "")
        except Exception:
            return False

    async def __aexit__(self, kind, error, trace) -> None:
        assert self._watching is not None and self._owner is not None
        self._watching.cancel()
        # Before the first await: a cancellation of ours that did not arrive yet would
        # stop the request here, although the block had ended. As `asyncio.timeout`.
        only_ours = self._lost and self._owner.uncancel() <= self._others
        stopped = only_ours and isinstance(error, asyncio.CancelledError)
        # Cancelling this task externally still interrupts cleanup. The lease
        # expires on its own if the release does not reach the database.
        await asyncio.gather(self._watching, return_exceptions=True)
        released = await self._release()
        if stopped or error is None and (self._lost or not released):
            raise LeaseLost("the lease was lost before the work finished")


__all__ = ["Held", "LeaseLost", "Locks"]
