"""`@stream` routes that return a SharedFlow or StateFlow: the native fan-out over real
HTTP/3 and HTTP/1.1 connections. Listeners leave in the middle, a limit is enforced,
and tenants do not see each other's items."""

import asyncio
from dataclasses import dataclass

from conftest import until

from vector2 import App, Caller, Flow, SharedFlow, StateFlow, stream, unit


@dataclass
class Item:
    n: int


TCP = {"server": {"http_tcp": True}}


async def fetch(tls, port, path, *options, token=None, http1=False):
    """curl's exit code, the body, and the status line with the content type."""
    args = tls.curl(port, path, "-N", "-w", "|%{http_code} %{content_type}", *options, token=token)
    if http1:
        args = ["--http1.1" if arg == "--http3-only" else arg for arg in args]
    process = await asyncio.create_subprocess_exec(
        *args, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE
    )
    out, _ = await process.communicate()
    body, _, head = out.decode().rpartition("|")
    return process.returncode, body, head


def start(tls, port, path, *options, token=None, http1=False):
    """Starts curl and returns a task with its result, so that the test can go on."""
    return asyncio.ensure_future(fetch(tls, port, path, *options, token=token, http1=http1))


def ndjson_lines(items) -> str:
    return "".join(f'{{"n":{n}}}\n' for n in items)


def sse_lines(items) -> str:
    return "".join(f'data: {{"n":{n}}}\n\n' for n in items)


async def test_every_listener_gets_every_item_over_http3(tls):
    bus = SharedFlow(buffer=16)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        plain = start(tls, server.port, "/feed/feed")
        events = start(tls, server.port, "/feed/feed", "-H", "Accept: text/event-stream")
        await until(lambda: bus.listeners == 2)
        for n in range(5):
            await bus.emit(Item(n))
        bus.close()
        code_a, body_a, head_a = await plain
        code_b, body_b, head_b = await events
    assert (code_a, body_a, head_a) == (0, ndjson_lines(range(5)), "200 application/x-ndjson")
    assert (code_b, body_b, head_b) == (0, sse_lines(range(5)), "200 text/event-stream")


async def test_every_listener_gets_every_item_over_http1(tls):
    bus = SharedFlow(buffer=16)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed, config=TCP).serve(**tls.files) as server, asyncio.timeout(20):
        first = start(tls, server.port, "/feed/feed", http1=True)
        second = start(tls, server.port, "/feed/feed", http1=True)
        await until(lambda: bus.listeners == 2)
        for n in range(3):
            await bus.emit(Item(n))
        bus.close()
        results = await asyncio.gather(first, second)
    assert results == [(0, ndjson_lines(range(3)), "200 application/x-ndjson")] * 2


async def test_a_client_that_leaves_is_removed_and_others_go_on(tls):
    bus = SharedFlow(buffer=16)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        staying = start(tls, server.port, "/feed/feed")
        leaving = start(tls, server.port, "/feed/feed", "--max-time", "1")
        await until(lambda: bus.listeners == 2)
        await bus.emit(Item(0))
        await leaving  # the client leaves after one second
        await until(lambda: bus.listeners == 1)
        await bus.emit(Item(1))
        bus.close()
        code, body, _ = await staying
    assert (code, body) == (0, ndjson_lines([0, 1]))
    assert bus.listeners == 0


async def test_state_sends_the_newest_value_first_and_then_changes(tls):
    state = StateFlow(Item(0))
    for n in range(1, 6):
        state.value = Item(n)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> StateFlow[Item]:
            return state

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        listener = start(tls, server.port, "/feed/feed")
        await until(lambda: state.listeners == 1)
        # Let the response take the first value before the next change, so the
        # listener sees both. (Without the wait, a slow listener skips 5: by design.)
        await asyncio.sleep(0.3)
        state.value = Item(6)
        state.close()
        code, body, _ = await listener
    assert (code, body) == (0, ndjson_lines([5, 6]))


async def test_a_listener_over_the_limit_gets_an_error_answer(tls):
    bus = SharedFlow(buffer=4, max_listeners=1)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        first = start(tls, server.port, "/feed/feed")
        await until(lambda: bus.listeners == 1)
        _, _, head = await fetch(tls, server.port, "/feed/feed")
        assert not head.startswith("200 ")
        bus.close()
        assert (await first)[0] == 0


async def test_tenants_have_their_own_flows(tls):
    flows = {"blue": SharedFlow(buffer=8), "red": SharedFlow(buffer=8)}

    @unit
    class Feed:
        @stream
        def feed(self, caller: Caller) -> SharedFlow[Item]:
            return flows[caller.tenant]

    tokens = {"blue-token": Caller("blue"), "red-token": Caller("red")}
    async with App(Feed, tokens=tokens).serve(**tls.files) as server, asyncio.timeout(20):
        blue = start(tls, server.port, "/feed/feed", token="blue-token")
        red = start(tls, server.port, "/feed/feed", token="red-token")
        await until(lambda: flows["blue"].listeners == 1 and flows["red"].listeners == 1)
        for n in range(3):
            await flows["blue"].emit(Item(n))
        flows["blue"].close()
        flows["red"].close()
        blue_result, red_result = await asyncio.gather(blue, red)
    assert blue_result[1] == ndjson_lines(range(3))
    assert red_result[1] == ""


async def test_an_overflow_wait_flow_still_streams_through_python(tls):
    bus = SharedFlow(buffer=2, overflow="wait")

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        listener = start(tls, server.port, "/feed/feed")
        await until(lambda: bus.listeners == 1)
        for n in range(4):
            await bus.emit(Item(n))
        bus.close()
        code, body, _ = await listener
    assert (code, body) == (0, ndjson_lines(range(4)))


async def test_a_flow_source_still_works_next_to_a_shared_one(tls):
    bus = SharedFlow(buffer=4)

    async def ticks():
        for n in range(2):
            yield Item(n)

    @unit
    class Feed:
        @stream(public=True)
        def shared(self) -> SharedFlow[Item]:
            return bus

        @stream(public=True)
        def plain(self) -> Flow[Item]:
            return Flow(ticks)

    async with App(Feed).serve(**tls.files) as server, asyncio.timeout(20):
        assert (await fetch(tls, server.port, "/feed/plain"))[1] == ndjson_lines(range(2))
        listener = start(tls, server.port, "/feed/shared")
        await until(lambda: bus.listeners == 1)
        bus.close()
        assert await listener == (0, "", "200 application/x-ndjson")
