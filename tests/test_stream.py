"""`@stream` over HTTP/3: formats, slow clients, clients that leave, failures."""

import asyncio
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest
from conftest import until

from vector2 import (
    App,
    Caller,
    Flow,
    Inject,
    Limits,
    NotFound,
    StartupError,
    provider,
    query,
    stream,
    unit,
)


@dataclass
class Tick:
    n: int
    text: str = "a\nb"


async def ticks(count=3):
    for n in range(count):
        yield Tick(n)


async def read(tls, port, path, *options, token=None):
    """Returns curl's exit code, the body and the status with content type."""
    process = await tls.start(
        port, path, "-N", "-w", "|%{http_code} %{content_type}", *options, token=token
    )
    out, _ = await process.communicate()
    body, _, head = out.decode().rpartition("|")
    return process.returncode, body, head


async def test_both_formats(tls):
    @unit
    class Clock:
        @stream(public=True)
        def flow(self, count: int = 3) -> Flow[Tick]:
            return Flow(lambda: ticks(count)).filter(lambda t: t.n != 1)

        @stream(public=True)
        async def own(self) -> AsyncIterator[Tick]:
            yield Tick(7)

        @stream(public=True)
        async def later(self) -> Flow[Tick]:
            await asyncio.sleep(0.001)
            return Flow(ticks)

    lines = '{"n":0,"text":"a\\nb"}\n{"n":2,"text":"a\\nb"}\n'
    async with App(Clock).serve(**tls.files) as server:
        port = server.port
        assert await read(tls, port, "/clock/flow") == (0, lines, "200 application/x-ndjson")
        accept = ("-H", "accept: text/html, Text/Event-Stream;q=0.9")
        code, body, head = await read(tls, port, "/clock/flow", *accept)
        assert (code, head) == (0, "200 text/event-stream")
        assert body == "".join(f"data: {line}\n\n" for line in lines.splitlines())
        assert await read(
            tls, port, "/clock/flow", "-H", "Accept: text/event-stream;q=0.000, */*"
        ) == (0, lines, "200 application/x-ndjson")
        assert await read(
            tls, port, "/clock/flow", "-H", "Accept: text/event-stream;q=1.001"
        ) == (0, lines, "200 application/x-ndjson")
        assert await read(
            tls, port, "/clock/flow", "-H", 'Accept: text/html;tag="a,text/event-stream,z"'
        ) == (0, lines, "200 application/x-ndjson")
        assert await read(tls, port, "/clock/flow?count=0") == (0, "", "200 application/x-ndjson")
        assert (await read(tls, port, "/clock/own"))[1] == '{"n":7,"text":"a\\nb"}\n'
        assert len((await read(tls, port, "/clock/later"))[1].splitlines()) == 3
        assert await read(tls, port, "/clock/flow", "-I", "--max-time", "5")
        await until(lambda: server.stats().in_flight == 0)
    assert server.stats().cancelled <= 1, "only HEAD may cut its source short"


async def test_an_item_arrives_before_the_next_one_exists(tls):
    more = asyncio.Event()

    @unit
    class Clock:
        @stream(public=True)
        async def own(self) -> AsyncIterator[int]:
            yield 1
            await more.wait()
            yield 2

    async with App(Clock).serve(**tls.files) as server, asyncio.timeout(10):
        process = await tls.start(server.port, "/clock/own", "-N")
        assert await process.stdout.readline() == b"1\n"
        more.set()
        assert await process.stdout.readline() == b"2\n"
        assert await process.wait() == 0


async def test_transport_activity_tracks_http3_stream_lifetime(tls):
    finish = asyncio.Event()

    @unit
    class Clock:
        @stream(public=True)
        async def hold(self) -> AsyncIterator[int]:
            yield 1
            await finish.wait()

    async with App(Clock, config={"limits": {"idle_timeout": 2}}).serve(**tls.files) as server:
        assert server.transport_activity()[0] == 0
        idle_tasks = server.transport_activity()[1]
        async with asyncio.timeout(10):
            process = await tls.start(server.port, "/clock/hold", "-N", "--max-time", "5")
            try:
                assert await process.stdout.readline() == b"1\n"
                connections, tasks = server.transport_activity()
                assert connections == 1
                assert tasks > idle_tasks
                finish.set()
                await process.communicate()
                assert process.returncode == 0
                await until(lambda: server.transport_activity() == (0, idle_tasks))
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.communicate()
    assert server.transport_activity() == (0, 0)


async def test_a_large_stream_is_complete(tls):
    @unit
    class Big:
        @stream(public=True)
        async def own(self) -> AsyncIterator[list[int | str]]:
            for n in range(20_000):
                yield [n, "x" * (n % 200)]

    async with App(Big).serve(**tls.files) as server:
        code, body, _ = await read(tls, server.port, "/big/own")
    rows = [json.loads(line) for line in body.splitlines()]
    assert code == 0
    assert [len(text) for _, text in rows] == [n % 200 for n in range(20_000)]
    assert [n for n, _ in rows] == list(range(20_000))


async def test_sse_order_and_response_headers(tls):
    @unit
    class Feed:
        @stream(public=True)
        async def items(self) -> AsyncIterator[tuple[int, str]]:
            for n in range(10_000):
                yield n, "雪\r\n"

    async with App(Feed).serve(**tls.files) as server:
        process = await tls.start(
            server.port, "/feed/items", "-N", "-i", "-H", "Accept: text/event-stream"
        )
        out, _ = await process.communicate()
        assert process.returncode == 0
    head, body = out.split(b"\r\n\r\n", 1)
    assert b"content-type: text/event-stream" in head.lower()
    assert b"cache-control: no-store" in head.lower()
    assert b"vary: accept" in head.lower()
    assert body == b"".join(
        f'data: [{n},"雪\\r\\n"]\n\n'.encode() for n in range(10_000)
    )


async def test_sse_frame_limit(tls):
    @unit
    class Feed:
        @stream(public=True)
        async def items(self, extra: int) -> AsyncIterator[str]:
            # Quotes use two bytes each. With the prefix, quotes and line
            # endings, this has a total size of 64 KiB plus extra bytes.
            yield '"' * ((64 * 1024 - 10) // 2) + "x" * extra

    accept = ("-H", "Accept: text/event-stream")
    async with App(Feed).serve(**tls.files) as server:
        code, body, head = await read(tls, server.port, "/feed/items?extra=0", *accept)
        assert (code, len(body), head) == (0, 64 * 1024, "200 text/event-stream")
        code, body, head = await read(tls, server.port, "/feed/items?extra=1", *accept)
        assert code == 0 and head.startswith("500 ")
        assert json.loads(body)["error"]["code"] == "E_INTERNAL"
        code, body, head = await read(tls, server.port, "/feed/items?extra=1")
        assert (code, len(body), head) == (0, 64 * 1024 - 6, "200 application/x-ndjson")


@pytest.mark.parametrize("events", [False, True])
async def test_a_slow_client_slows_the_source(tls, events):
    made = 0

    @unit
    class Big:
        @stream(public=True)
        async def own(self) -> AsyncIterator[str]:
            nonlocal made
            while True:
                made += 1
                yield "x" * 1000

        @stream(public=True)
        async def other(self) -> AsyncIterator[str]:
            yield "ready"

    async with App(Big).serve(**tls.files) as server, asyncio.timeout(20):
        accept = ("-H", "Accept: text/event-stream") if events else ()
        process = await tls.start(
            server.port, "/big/own", "-N", "--limit-rate", "20k", "--max-time", "4", *accept
        )
        await until(lambda: made > 0)
        await asyncio.sleep(1)
        before = made
        async with asyncio.timeout(1):
            code, body, _ = await read(tls, server.port, "/big/other", *accept)
        assert (code, body) == (0, 'data: "ready"\n\n' if events else '"ready"\n')
        await asyncio.sleep(1)
        # 64 KiB here, 1 MiB in QUIC and what curl takes. Never without end.
        assert made < 4000
        assert made - before < 400
        process.stdout.feed_eof()
        await process.wait()
        await until(lambda: server.stats().in_flight == 0)
        after = made
        await asyncio.sleep(0.05)
        assert made == after


@pytest.mark.parametrize("events", [False, True])
async def test_the_source_closes_when_the_client_leaves(tls, events):
    closed = []

    @provider(scope="request")
    async def session() -> AsyncIterator[Tick]:
        try:
            yield Tick(1)
        finally:
            closed.append("session")

    @unit
    class Clock:
        @stream
        async def waits(self, caller: Caller, tick: Inject[Tick], broken: bool = False) -> AsyncIterator[list[str | int]]:
            try:
                yield [caller.tenant, tick.n]
                if broken:
                    yield object()
                await asyncio.sleep(60)
            finally:
                closed.append("source")

    app = App(Clock, provide=[session], tokens={"t": Caller("blue")})
    async with app.serve(**tls.files) as server, asyncio.timeout(10):
        accept = ("-H", "Accept: text/event-stream") if events else ()
        code, body, _ = await read(
            tls, server.port, "/clock/waits", "--max-time", "1", *accept, token="t"
        )
        assert (code, body) == (28, 'data: ["blue",1]\n\n' if events else '["blue",1]\n')
        await until(lambda: len(closed) == 2)
        assert closed == ["source", "session"], "the session outlives the stream"
        assert server.stats().cancelled == 1
        closed.clear()
        code, _, _ = await read(tls, server.port, "/clock/waits?broken=true", *accept, token="t")
        assert code != 0 and closed == ["source", "session"]
        assert (await read(tls, server.port, "/clock/waits", *accept))[2].startswith("401 ")


async def test_failures(tls, caplog):
    @unit
    class Clock:
        @stream(public=True)
        async def before(self) -> AsyncIterator[int]:
            raise NotFound("no such clock")
            yield

        @stream(public=True)
        async def middle(self) -> AsyncIterator[int]:
            yield 1
            await asyncio.sleep(0.05)
            raise ValueError("secret detail")

        @stream(public=True)
        async def public_error(self) -> AsyncIterator[int]:
            yield 1
            raise NotFound("gone while reading")

        @stream(public=True)
        async def unknown_type(self) -> AsyncIterator[str]:
            yield object()

        @stream(public=True)
        def not_a_flow(self) -> list[int]:
            return [1]

    async with App(Clock).serve(**tls.files) as server:
        port = server.port
        reply = await tls.get(port, "/clock/before")
        assert (reply.status, reply.error) == (404, "E_NOT_FOUND")
        for path in ("/clock/middle", "/clock/public-error"):
            code, body, _ = await read(tls, port, path)
            assert code != 0, "a broken stream must not look complete"
            assert "secret" not in body
        for path in ("/clock/unknown-type", "/clock/not-a-flow"):
            assert (await tls.get(port, path)).status == 500
        assert (await tls.get(port, "/clock/before")).status == 404
    failed = [r.getMessage() for r in caplog.records if "failed" in r.getMessage()]
    assert sorted(failed) == [
        "Clock.middle failed",
        "Clock.not_a_flow failed",
        "Clock.public_error failed",
        "Clock.unknown_type failed",
    ]


async def test_a_quiet_stream_stays_open(tls):
    @unit
    class Clock:
        @stream(public=True)
        async def quiet(self) -> AsyncIterator[int]:
            await asyncio.sleep(2.5)
            yield 1

    limits = Limits(idle_timeout=1.5, request_deadline=2)
    async with App(Clock, limits=limits).serve(**tls.files) as server:
        # Longer than the idle timeout and than the request deadline.
        code, body, _ = await read(tls, server.port, "/clock/quiet")
        assert code == 0
        assert body.strip("\n") == "1" and body.startswith("\n")
        code, body, _ = await read(
            tls, server.port, "/clock/quiet", "-H", "accept: text/event-stream"
        )
        assert code == 0
        assert body.startswith(":\n\n") and body.endswith("data: 1\n\n")


async def test_streams_and_queries_share_the_loop(tls):
    @unit
    class Clock:
        @stream(public=True)
        async def fast(self) -> AsyncIterator[str]:
            while True:
                yield "x" * 100

        @query(public=True)
        def ping(self) -> int:
            return 1

    async with App(Clock).serve(**tls.files) as server:
        process = await tls.start(server.port, "/clock/fast", "-o", "/dev/null", "--max-time", "2")
        for _ in range(5):
            async with asyncio.timeout(1):
                assert (await tls.get(server.port, "/clock/ping")).body == "1"
        await process.wait()


def test_mistakes():
    def broken(match, method):
        with pytest.raises(StartupError, match=match):
            App(unit(type("U", (), {"f": method})))

    @query(public=True)
    async def query_yields(self) -> AsyncIterator[int]:
        yield 1

    @stream(public=True)
    def plain_yields(self) -> AsyncIterator[int]:
        yield 1

    broken("it cannot yield. Use @stream", query_yields)
    broken("Use @stream and async def", plain_yields)
