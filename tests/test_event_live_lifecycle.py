"""Check worker-local notices against transaction and handler lifetimes."""

import asyncio
from contextlib import AsyncExitStack, aclosing
from decimal import Decimal

import pytest

from vector2 import App, Caller, Overloaded, StartupError, live_events, publish, unit
from vector2.config.settings import Config
from vector2.data import batch
from vector2.data.db import open_db
from vector2.events.bus import EventBus

from test_events import Orders, Placed


async def test_readers_attach_before_commit_and_close_with_handler(database):
    settings = Config({"database": database}).database
    bus = EventBus.build((Orders,))
    message = Placed(order_id=7, total=Decimal("1.00"))
    stream = reading = None
    try:
        async with open_db(settings) as db:
            with bus.context(Orders):
                with bus.context("Streams.event_feed", can_publish=False):
                    stream = aiter(live_events(Placed, buffer=1))
                async with db.transaction():
                    await db._run("SELECT 1", [])
                    await publish(message)
                    reading = asyncio.create_task(anext(stream))
                    await asyncio.sleep(0)
                    assert not reading.done()
                assert await asyncio.wait_for(reading, timeout=2) == message
                reading = asyncio.create_task(anext(stream))
                await asyncio.sleep(0)
                assert not reading.done()
            with pytest.raises(StopAsyncIteration):
                await asyncio.wait_for(reading, timeout=2)
    finally:
        if reading is not None:
            reading.cancel()
            await asyncio.gather(reading, return_exceptions=True)
        if stream is not None:
            await stream.aclose()


def test_units_have_distinct_names_when_they_use_events():
    owner = unit(type("Duplicate", (), {"publishes": (Placed,)}))
    other = unit(type("Duplicate", (), {}))
    with pytest.raises(StartupError, match="distinct name"):
        EventBus.build((owner, other))


async def test_live_reader_limits_leave_space_for_another_tenant():
    blue = Caller("blue")
    green = Caller("green")
    app = App(Orders, tokens={"blue": blue}, config={
        "events": {"live_readers": 3, "live_readers_per_tenant": 2},
    })
    bus = app._graph.events
    message = Placed(order_id=7, total=Decimal("1.00"))

    async with AsyncExitStack() as readers:
        async def receive(_caller):
            reader = await readers.enter_async_context(aclosing(aiter(live_events(Placed))))
            reading = asyncio.create_task(anext(reader))
            try:
                await asyncio.sleep(0)
                if not reading.done():
                    await publish(message)
                assert await asyncio.wait_for(reading, timeout=2) == message
            finally:
                if not reading.done():
                    reading.cancel()
                    await asyncio.gather(reading, return_exceptions=True)
            return reader

        read = batch.handler(receive, "Orders.live", 0, public=False, extra=False)
        with bus.context(Orders):
            first = await read(blue)
            await read(blue)
            with pytest.raises(Overloaded, match="tenant"):
                await read(Caller("blue", user_id="another-user"))
            await read(green)
            with pytest.raises(Overloaded, match="worker"):
                await read(Caller("red"))
            await first.aclose()
            await read(Caller("red"))

        # The previously registered streams are still held by the stack.
        with bus.context(Orders):
            await read(blue)


@pytest.mark.parametrize(("limits", "field"), [
    ({"live_readers": 1}, "live_readers"),
    ({"live_readers": 1025}, "live_readers"),
    ({"live_readers_per_tenant": 0}, "live_readers_per_tenant"),
    ({"live_readers_per_tenant": True}, "live_readers_per_tenant"),
    ({"live_readers": 16}, "live_readers_per_tenant"),
    ({"live_readers": 3, "live_readers_per_tenant": 4}, "live_readers_per_tenant"),
])
def test_live_reader_limits_validate_at_startup(limits, field):
    with pytest.raises(StartupError, match=rf"\[events\].*{field}"):
        App(config={"events": limits})
