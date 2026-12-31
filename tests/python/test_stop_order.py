"""What a stop does: which stop hooks run, and what is waited for before the
providers close."""

import asyncio

import pytest

from conftest import TCP
from vector2 import App, _remote, on_start, on_stop, service, unit

LOG: list[str] = []


async def test_a_cancel_in_a_start_hook_stops_only_what_started(serving):
    LOG.clear()

    @service
    class First:
        @on_start
        async def up(self) -> None:
            LOG.append("first up")

        @on_stop
        async def down(self) -> None:
            LOG.append("first down")


    @unit
    class Second:
        first: First

        @on_start
        async def up(self) -> None:
            LOG.append("second begins")
            await asyncio.sleep(30)

        @on_stop
        async def down(self) -> None:
            LOG.append("second down")

    async def serve():
        async with serving(App(Second, provide=[First], config=TCP)):
            pass

    task = asyncio.create_task(serve())
    while "second begins" not in LOG and not task.done():
        await asyncio.sleep(0.01)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert LOG == ["first up", "second begins", "first down"]


async def test_the_calls_of_other_services_end_before_the_stop_goes_on(monkeypatch):
    seen: list[str] = []
    calls = [("call", 1)]

    async def ask(*_):
        if calls:
            return calls.pop()
        await asyncio.sleep(30)

    async def served(*_):
        try:
            seen.append("running")
            await asyncio.sleep(30)
        finally:
            await asyncio.sleep(0.05)
            seen.append("ended")

    monkeypatch.setattr(_remote, "module_ask", ask)
    monkeypatch.setattr(_remote, "_serve", served)
    taking = asyncio.create_task(_remote._take({}, None, False, False))
    while not seen and not taking.done():
        await asyncio.sleep(0.01)
    await _remote.stop(taking)
    assert seen == ["running", "ended"]
