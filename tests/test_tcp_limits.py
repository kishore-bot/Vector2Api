"""The TCP connection limits as settings: defaults, checks, and the native manifest."""

import asyncio

import pytest
from conftest import until

from vector2 import App, Limits, SharedFlow, stream, unit
from vector2.cli import native_build


def test_defaults_are_high_enough_for_sse_and_a_proxy():
    limits = Limits()
    assert limits.tcp_connections == 1_024
    assert limits.tcp_connections_per_address == 256
    assert limits.max_connections == 10_000


@pytest.mark.parametrize("name", ["tcp_connections", "tcp_connections_per_address", "max_live"])
def test_a_tcp_limit_is_at_least_one(name):
    with pytest.raises(ValueError, match=f"Limits.{name} cannot be 0"):
        Limits(**{name: 0})


def test_the_native_manifest_gets_the_tcp_limits():
    assert "tcp_connections" in native_build._LIMITS
    assert "tcp_connections_per_address" in native_build._LIMITS
    assert "max_live" in native_build._LIMITS


async def test_max_live_sets_the_seats_for_server_sent_events(tls):
    bus = SharedFlow()

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[int]:
            return bus

    limits = Limits(max_live=32)  # one address may hold 2
    async with App(Feed, limits=limits).serve(**tls.files) as server, asyncio.timeout(20):
        events = ("-N", "-H", "Accept: text/event-stream", "-w", "|%{http_code}")
        open_ = [await asyncio.create_subprocess_exec(*tls.curl(server.port, "/feed/feed", *events),
                                                      stdout=asyncio.subprocess.PIPE) for _ in range(2)]
        await until(lambda: bus.listeners == 2)
        third = await asyncio.create_subprocess_exec(*tls.curl(server.port, "/feed/feed", *events),
                                                     stdout=asyncio.subprocess.PIPE)
        assert (await third.communicate())[0].endswith(b"|429")
        bus.close()
        for client in open_:
            assert (await client.communicate())[0].endswith(b"|200")
