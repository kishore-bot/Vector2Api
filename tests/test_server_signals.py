"""One signal wakes Python for all calls that arrive together. No call may miss it."""

import asyncio
import ssl
from collections.abc import AsyncIterator

import pytest
from conftest import until

from vector2 import App, query, stream, unit

ORIGIN = "https://client.test"


async def test_no_call_waits_forever_under_load_with_streams_cancels_and_a_stop(tls):
    client = pytest.importorskip("websockets.asyncio.client")
    context = ssl.create_default_context(cafile=tls.cert)
    left = 0

    @unit
    class Load:
        @query(public=True)
        async def quick(self) -> int:
            return 1

        @query(public=True)
        async def slow(self) -> int:
            nonlocal left
            try:
                await asyncio.sleep(0.3)
            except asyncio.CancelledError:
                left += 1
                raise
            return 2

        @stream(public=True)
        async def ticks(self) -> AsyncIterator[int]:
            n = 0
            while True:
                yield n
                n += 1
                await asyncio.sleep(0.01)

    app = App(Load, config={"server": {"http_tcp": True, "websocket_origins": [ORIGIN]}})

    async def connect():
        return await asyncio.open_connection("127.0.0.1", server.port, ssl=context, server_hostname="localhost")

    def ask(writer, path, accept="application/json"):
        writer.write(f"GET /load/{path} HTTP/1.1\r\nHost: localhost\r\nAccept: {accept}\r\n\r\n".encode())

    async def answer(reader):
        head = await reader.readuntil(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 200 ")
        length = next(line for line in head.lower().split(b"\r\n") if line.startswith(b"content-length:"))
        return await reader.readexactly(int(length.split(b":")[1]))

    async def steady():
        reader, writer = await connect()
        for _ in range(60):
            ask(writer, "quick")
            assert await answer(reader) == b"1"
        writer.close()

    async def leaving():
        for _ in range(5):
            _, writer = await connect()
            ask(writer, "slow")
            await asyncio.sleep(0.05)
            writer.transport.abort()

    async def last():
        reader, writer = await connect()
        ask(writer, "slow")
        body = await answer(reader)
        writer.close()
        return body

    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        events, events_writer = await connect()
        ask(events_writer, "ticks", "text/event-stream")
        url = f"wss://localhost:{server.port}/load/ticks"
        async with client.connect(url, host="127.0.0.1", ssl=context, origin=ORIGIN, proxy=None) as socket:
            await socket.send(b"")
            await asyncio.gather(*(steady() for _ in range(24)), *(leaving() for _ in range(4)))
            # Both streams still move after the load.
            for _ in range(20):
                await socket.recv()
                await events.readuntil(b"\n\n")
        events_writer.close()
        await until(lambda: server.stats().in_flight == 0)
        assert left == 20

        # A stop answers the calls that are running.
        waiting = [asyncio.create_task(last()) for _ in range(12)]
        await until(lambda: server.stats().in_flight == 12)
        server.stop()
        assert await asyncio.gather(*waiting) == [b"2"] * 12
        assert await server.finished() == 0
