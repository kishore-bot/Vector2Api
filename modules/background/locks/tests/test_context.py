import asyncio

import pytest

from vector2 import locks


def test_a_lost_lease_cancels_and_releases_the_block(monkeypatch):
    calls = []

    async def send(service, args, *_):
        calls.append(service)
        if service == "locks.acquire/1":
            return "test", 42, 0
        return False

    monkeypatch.setattr(locks, "module_ask", send)

    async def run():
        with pytest.raises(locks.LeaseLost):
            async with locks.Locks().hold("report", seconds=1) as entering:
                assert entering.fence == 42
                await asyncio.sleep(3)
                pytest.fail("the lease should have cancelled this task")
        assert asyncio.current_task().cancelling() == 0

    asyncio.run(run())
    assert calls == ["locks.acquire/1", "locks.renew/1", "locks.release/1"]


def test_a_lease_lost_as_the_block_ends_says_so_and_does_not_cancel_the_request(monkeypatch):
    async def send(service, args, *_):
        return ("test", 1, 0) if service == "locks.acquire/1" else False

    monkeypatch.setattr(locks, "module_ask", send)

    async def run():
        owner, hold = asyncio.current_task(), locks.Locks().hold("report", seconds=30)
        with pytest.raises(locks.LeaseLost):
            async with hold:
                # What the watcher does, and then the block ends without another await.
                hold._lost = True
                owner.cancel("the lease of a lock was lost")
        # The request goes on: its next await is not cancelled.
        await asyncio.sleep(0)
        assert owner.cancelling() == 0

    asyncio.run(run())


def test_a_cancelled_request_stays_cancelled(monkeypatch):
    async def send(service, args, *_):
        return ("test", 1, 0) if service == "locks.acquire/1" else True

    monkeypatch.setattr(locks, "module_ask", send)

    async def run():
        async def request():
            async with locks.Locks().hold("report", seconds=30):
                await asyncio.sleep(30)

        task = asyncio.create_task(request())
        await asyncio.sleep(0.01)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task

    asyncio.run(run())
