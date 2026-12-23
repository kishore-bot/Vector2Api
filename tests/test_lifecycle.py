"""@on_start and @on_stop: order, failures, timeouts, and the server wiring."""

import asyncio
import logging

import pytest

from vector2 import App, StartupError, on_start, on_stop, query, unit
from vector2.core.lifecycle import running_hooks
from vector2.core.osfs import selector_loop_factory


def test_start_in_unit_order_and_stop_in_reverse():
    log = []

    @unit
    class Orders:
        @on_start
        async def open_pool(self):
            log.append("orders up")

        @on_stop
        async def close_pool(self):
            log.append("orders down")

        @on_start
        async def warm(self):
            log.append("orders warm")

    @unit
    class Stock:
        @on_start
        async def up(self):
            log.append("stock up")

        @on_stop
        async def down(self):
            log.append("stock down")

    app = App(Orders, Stock, config={})

    async def main():
        async with running_hooks(app._graph):
            log.append("serving")

    asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == [
        "orders up", "orders warm", "stock up",
        "serving",
        "stock down", "orders down",
    ]


def test_a_failing_start_hook_stops_startup_and_stops_the_earlier_ones():
    log = []

    @unit
    class First:
        @on_start
        async def up(self):
            log.append("first up")

        @on_stop
        async def down(self):
            log.append("first down")

    @unit
    class Second:
        @on_start
        async def up(self):
            raise RuntimeError("no database")

        @on_stop
        async def down(self):
            log.append("second down")

    app = App(First, Second, config={})

    async def main():
        async with running_hooks(app._graph):
            log.append("serving")

    with pytest.raises(StartupError, match="Second.up failed while starting: no database"):
        asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == ["first up", "first down"]


def test_a_start_hook_that_is_too_slow_stops_startup():
    @unit
    class Slow:
        @on_start(timeout=0.01)
        async def up(self):
            await asyncio.sleep(5)

    app = App(Slow, config={})

    async def main():
        async with running_hooks(app._graph):
            pass

    with pytest.raises(StartupError, match="did not finish starting within 0.01s"):
        asyncio.run(main(), loop_factory=selector_loop_factory())


def test_stop_hooks_run_after_an_error_in_the_body(caplog):
    log = []

    @unit
    class Orders:
        @on_stop
        async def down(self):
            log.append("down")

    app = App(Orders, config={})

    async def main():
        async with running_hooks(app._graph):
            raise KeyError("body failed")

    with pytest.raises(KeyError):
        asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == ["down"]


def test_a_failing_stop_hook_is_logged_and_the_others_still_run(caplog):
    log = []

    @unit
    class First:
        @on_stop
        async def down(self):
            log.append("first down")

    @unit
    class Second:
        @on_stop
        async def down(self):
            raise OSError("socket already closed")

    app = App(First, Second, config={})

    async def main():
        async with running_hooks(app._graph):
            pass

    with caplog.at_level(logging.ERROR, logger="vector2"):
        asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == ["first down"]
    assert any("Second.down failed while stopping" in r.getMessage() for r in caplog.records)


def test_a_stop_hook_over_its_timeout_is_cut_off_and_logged(caplog):
    log = []

    @unit
    class Slow:
        @on_stop(timeout=0.01)
        async def down(self):
            await asyncio.sleep(5)
            log.append("never")

    @unit
    class Quick:
        @on_stop
        async def down(self):
            log.append("quick down")

    app = App(Slow, Quick, config={})

    async def main():
        async with running_hooks(app._graph):
            pass

    with caplog.at_level(logging.ERROR, logger="vector2"):
        asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == ["quick down"]
    assert any("Slow.down did not finish stopping within 0.01s" in r.getMessage() for r in caplog.records)


def test_misuse_is_refused_when_the_decorator_is_applied():
    with pytest.raises(TypeError, match="must be `async def`"):
        on_start(lambda self: None)

    with pytest.raises(ValueError, match="timeout"):
        on_stop(timeout=0)

    with pytest.raises(ValueError, match="timeout"):
        on_start(timeout=True)


def test_hooks_do_not_run_for_operations_only_units():
    @unit
    class Plain:
        @query(public=True)
        def value(self) -> int:
            return 1

    app = App(Plain, config={})

    async def main():
        async with running_hooks(app._graph):
            return "ok"

    assert asyncio.run(main(), loop_factory=selector_loop_factory()) == "ok"


def test_the_server_runs_start_hooks_before_listening_and_stop_hooks_after(tls):
    log = []

    @unit
    class Orders:
        @on_start
        async def up(self):
            log.append("up")

        @on_stop
        async def down(self):
            log.append("down")

        @query(public=True)
        def ping(self) -> str:
            return "pong"

    app = App(Orders, config={})

    async def main():
        async with app.serve(**tls.files) as server:
            log.append(f"listening:{server.port > 0}")

    asyncio.run(main(), loop_factory=selector_loop_factory())
    assert log == ["up", "listening:True", "down"]
