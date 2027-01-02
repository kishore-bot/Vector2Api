"""A caller that is cancelled while its lock is taken does not leave it held."""

import asyncio

import pytest

locks = pytest.importorskip("vector2.locks")


async def test_a_cancel_while_a_lock_is_taken_gives_it_back(monkeypatch):
    taken, released = asyncio.Event(), []

    async def ask(name, args, *_):
        if name == "locks.acquire/1":
            await taken.wait()
            return ["0" * 32, 7, 0]
        released.append(args[2:])
        return True

    monkeypatch.setattr(locks, "module_ask", ask)

    async def work():
        async with locks.Locks().hold("report"):
            raise AssertionError("the block must not start")

    task = asyncio.create_task(work())
    await asyncio.sleep(0)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    # The answer comes after the caller left.
    taken.set()
    for _ in range(10):
        await asyncio.sleep(0)
    assert released == [("0" * 32, 7)]
