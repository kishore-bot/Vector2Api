"""Hooks and shutdown: start hooks run in order and stop hooks in reverse, a
slow or failing hook is reported, a stop lets running requests finish, a
second stop cuts them off, and handlers that ignore cancellation are logged."""

import asyncio
import contextlib
import http.client
import logging

import pytest

from vector2 import App, StartupError, on_start, on_stop, query, unit
from vector2 import _loop
from conftest import TCP, Client

EVENTS: list[str] = []


@unit
class First:
    @on_start
    async def up(self):
        EVENTS.append("start first")

    @on_stop
    async def down(self):
        EVENTS.append("stop first")

    @query(public=True)
    def ping(self) -> str:
        return "first"


@unit
class Second:
    @on_start
    async def up(self):
        EVENTS.append("start second")

    @on_stop
    async def down(self):
        EVENTS.append("stop second")

    @query(public=True)
    def ping(self) -> str:
        return "second"


async def test_start_in_order_and_stop_in_reverse(serving):
    EVENTS.clear()
    app = App(First, Second, config=TCP)
    async with serving(app):
        assert EVENTS == ["start first", "start second"]
    assert EVENTS == ["start first", "start second", "stop second", "stop first"]


async def test_hook_that_does_not_finish_in_time_stops_the_start(serving):
    @unit
    class Slow:
        @on_start(timeout=0.05)
        async def up(self):
            await asyncio.sleep(5)

    app = App(Slow, config=TCP)
    with pytest.raises(StartupError, match="did not finish starting within 0.05s"):
        async with app.serve(port=0):
            pass


async def test_failing_start_hook_is_named_and_earlier_units_are_stopped():
    EVENTS.clear()

    @unit
    class Early:
        @on_start
        async def up(self):
            EVENTS.append("start early")

        @on_stop
        async def down(self):
            EVENTS.append("stop early")

    @unit
    class Broken:
        @on_start
        async def up(self):
            raise RuntimeError("the cache is down")

        @on_stop
        async def down(self):
            EVENTS.append("stop broken")

    app = App(Early, Broken, config=TCP)
    with pytest.raises(StartupError, match="failed while starting: the cache is down"):
        async with app.serve(port=0):
            pass
    assert EVENTS == ["start early", "stop early"]


async def test_stop_hook_that_is_too_slow_is_cut_off_and_logged(caplog):
    caplog.set_level(logging.ERROR, logger="vector2")

    @unit
    class SlowStop:
        @on_stop(timeout=0.05)
        async def down(self):
            await asyncio.sleep(5)

    app = App(SlowStop, config=TCP)
    async with app.serve(port=0):
        pass
    assert any("did not finish stopping within" in r.getMessage() for r in caplog.records)


async def test_failing_stop_hook_is_logged_and_the_stop_goes_on(caplog):
    caplog.set_level(logging.ERROR, logger="vector2")
    EVENTS.clear()

    @unit
    class Failing:
        @on_stop
        async def down(self):
            raise RuntimeError("flush failed")

    @unit
    class Other:
        @on_stop
        async def down(self):
            EVENTS.append("stop other")

    app = App(Failing, Other, config=TCP)
    async with app.serve(port=0):
        pass
    assert EVENTS == ["stop other"]
    assert any("failed while stopping" in r.getMessage() for r in caplog.records)


async def test_stop_lets_a_running_request_finish(serving):
    started = asyncio.Event()

    @unit
    class Busy:
        @query(public=True)
        async def work(self) -> str:
            started.set()
            await asyncio.sleep(0.3)
            return "done"

    app = App(Busy, config=TCP)
    async with serving(app) as (client, server):
        pending = asyncio.create_task(client.call("GET", "/busy/work"))
        await asyncio.wait_for(started.wait(), 5)
        server.stop()
        reply = await pending
        assert reply.status == 200
        assert reply.json == "done"
        assert await server.finished() == 0


async def test_second_stop_cuts_off_what_is_left(serving, caplog):
    caplog.set_level(logging.ERROR, logger="vector2")
    started = asyncio.Event()

    @unit
    class Stuck:
        @query(public=True)
        async def hang(self) -> str:
            started.set()
            await asyncio.sleep(30)
            return "never"

    app = App(Stuck, config=TCP)
    async with serving(app) as (client, server):
        pending = asyncio.create_task(client.call("GET", "/stuck/hang"))
        await asyncio.wait_for(started.wait(), 5)
        server.stop()
        server.stop()
        cut = await server.finished()
        assert cut == 1
        with pytest.raises((OSError, http.client.HTTPException)):
            await pending


async def test_handler_that_ignores_cancellation_is_logged(monkeypatch, caplog):
    caplog.set_level(logging.ERROR, logger="vector2")
    monkeypatch.setattr(_loop, "_CLEANUP", 0.2)
    started = asyncio.Event()

    @unit
    class Stubborn:
        @query(public=True)
        async def hold(self) -> str:
            started.set()
            # Swallows the cancellation of the server. The one of asyncio.run ends it.
            with contextlib.suppress(asyncio.CancelledError):
                await asyncio.sleep(30)
            await asyncio.sleep(30)
            return "stubborn"

    app = App(Stubborn, config=TCP)
    async with app.serve(port=0) as server:
        client = Client(server.port, timeout=2)
        pending = asyncio.create_task(client.call("GET", "/stubborn/hold"))
        await asyncio.wait_for(started.wait(), 5)
        server.stop()
        server.stop()
        await server.finished()
        with pytest.raises((OSError, http.client.HTTPException)):
            await pending
    assert any("ignored their cancellation" in r.getMessage() for r in caplog.records)
