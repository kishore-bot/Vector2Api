"""What a stop does: which stop hooks run, and what is waited for before the
providers close."""

import asyncio

from vector2 import _remote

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
