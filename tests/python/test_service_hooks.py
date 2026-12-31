"""`@on_start` and `@on_stop` outside a unit: every object that is made once for
the app runs them, in the order of the injection."""

import asyncio
from typing import Protocol

import pytest

from vector2 import App, StartupError, contract, on_start, on_stop, query, repo, service, unit
from conftest import TCP


async def test_services_start_below_first_and_stop_in_reverse(serving):
    events: list[str] = []

    @repo
    class Rows:
        @on_start
        async def up(self):
            events.append("start rows")

        @on_stop
        async def down(self):
            events.append("stop rows")

    # Only another service uses it.
    @service
    class Prices:
        rows: Rows

        @on_start
        async def up(self):
            events.append("start prices")

        @on_stop
        async def down(self):
            events.append("stop prices")

    @service
    class Basket:
        prices: Prices

        @on_start
        async def up(self):
            events.append("start basket")

        @on_stop
        async def down(self):
            events.append("stop basket")

    @unit
    class Shop:
        basket: Basket

        @on_start
        async def up(self):
            events.append("start shop")

        @on_stop
        async def down(self):
            events.append("stop shop")

        @query(public=True)
        def ping(self) -> str:
            return "ok"

    async with serving(App(Shop, provide=[Basket, Prices, Rows], config=TCP)):
        assert events == ["start rows", "start prices", "start basket", "start shop"]
    assert events[4:] == ["stop shop", "stop basket", "stop prices", "stop rows"]


async def test_a_base_class_gives_its_hooks(serving):
    events: list[str] = []

    class Warm:
        @on_start
        async def up(self):
            events.append(type(self).__name__)

    @service
    class Cache(Warm):
        pass

    @unit
    class Shop:
        cache: Cache

    async with serving(App(Shop, provide=[Cache], config=TCP)):
        assert events == ["Cache"]


async def test_a_failing_hook_stops_what_started_before_it(caplog):
    events: list[str] = []

    @service
    class Below:
        @on_start
        async def up(self):
            events.append("start below")

        @on_stop
        async def down(self):
            events.append("stop below")

    @service
    class Broken:
        below: Below

        @on_start
        async def up(self):
            raise RuntimeError("no shelf")

        @on_stop
        async def down(self):
            events.append("stop broken")

    @unit
    class Shop:
        broken: Broken

        @on_start
        async def up(self):
            events.append("start shop")

        @on_stop
        async def down(self):
            events.append("stop shop")

    app = App(Shop, provide=[Broken, Below], config=TCP)
    with pytest.raises(StartupError, match="Broken.up failed while starting: no shelf"):
        async with app.serve(port=0):
            pass
    assert events == ["start below", "stop below"]


async def test_a_slow_service_stops_the_start(serving):
    @service
    class Slow:
        @on_start(timeout=0.05)
        async def up(self):
            await asyncio.sleep(5)

    @unit
    class Shop:
        slow: Slow

    with pytest.raises(StartupError, match="Slow.up did not finish starting within 0.05s"):
        async with App(Shop, provide=[Slow], config=TCP).serve(port=0):
            pass


def test_a_hook_of_a_service_must_be_async():
    @service
    class Wrong:
        @on_start
        def up(self):
            pass

    @unit
    class Shop:
        wrong: Wrong

    with pytest.raises(StartupError, match="Wrong.up: a start or stop hook is an `async def` method"):
        App(Shop, provide=[Wrong], config=TCP)


async def test_a_service_behind_a_contract_starts_once(serving):
    events: list[str] = []

    class Stock(Protocol):
        @query
        async def left(self) -> int: ...

    contract(Stock)

    @service
    class Shelf(Stock):
        @on_start
        async def up(self):
            events.append("up")

        async def left(self) -> int:
            return 1

    @unit
    class Shop:
        stock: Stock

    async with serving(App(Shop, provide=[Shelf], config=TCP)):
        assert events == ["up"]


def test_a_hook_that_asks_for_a_value_is_refused():
    @service
    class Asks:
        @on_stop
        async def down(self, reason: str) -> None: ...

    @unit(path="/asks")
    class Uses:
        asks: Asks

        @query(public=True)
        def one(self) -> int:
            return 1

    with pytest.raises(StartupError, match="Asks.down: a start or stop hook takes no value"):
        App(Uses, provide=[Asks], config=TCP)
