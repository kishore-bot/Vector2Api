"""Independent aioquic client for the WebTransport interoperability test."""

import asyncio
import ssl
import struct
import sys
from importlib.metadata import version

from aioquic.asyncio import QuicConnectionProtocol, connect
from aioquic.h3.connection import H3_ALPN, H3Connection
from aioquic.h3.events import DatagramReceived, HeadersReceived, WebTransportStreamDataReceived
from aioquic.quic.configuration import QuicConfiguration
from aioquic.quic.events import ConnectionTerminated


class Client(QuicConnectionProtocol):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.http = H3Connection(self._quic, enable_webtransport=True)
        self.headers = asyncio.Queue(1)
        self.datagrams = asyncio.Queue(1)
        self.received = asyncio.Event()
        self.closed = asyncio.Event()
        self.buffers = {}

    def quic_event_received(self, event):
        if isinstance(event, ConnectionTerminated):
            self.closed.set()
        for item in self.http.handle_event(event):
            if isinstance(item, HeadersReceived):
                self.headers.put_nowait(int(dict(item.headers)[b":status"]))
            elif isinstance(item, DatagramReceived):
                assert item.stream_id == self.session
                self.datagrams.put_nowait(item.data)
            elif isinstance(item, WebTransportStreamDataReceived):
                assert item.session_id == self.session
                self.buffers.setdefault(item.stream_id, bytearray()).extend(item.data)
                self.received.set()

    async def start(self, port, path, *, token=b"fixture", method=b"GET", origin=None):
        self.session = self._quic.get_next_available_stream_id()
        headers = [
            (b":method", b"CONNECT"),
            (b":scheme", b"https"),
            (b":authority", f"localhost:{port}".encode()),
            (b":path", path),
            (b":protocol", b"webtransport"),
            (b"vector-method", method),
        ]
        if token:
            headers.append((b"authorization", b"Bearer " + token))
        if origin:
            headers.append((b"origin", origin))
        self.http.send_headers(self.session, headers)
        self.transmit()
        return await self.headers.get()

    def stream(self):
        return self.http.create_webtransport_stream(self.session)

    def send(self, stream, values):
        data = b"".join(struct.pack("!I", len(body)) + body for body in values)
        self._quic.send_stream_data(stream, data)
        self.transmit()

    async def datagram(self):
        self.http.send_datagram(self.session, b"")
        self.transmit()
        data = await self.datagrams.get()
        assert data[:2] == b"\x00\xc8"
        return int(data[2:])

    async def read(self, stream, values):
        for value in values:
            expected = struct.pack("!IH", len(value) + 2, 200) + value
            while len(self.buffers.get(stream, b"")) < len(expected):
                self.received.clear()
                await self.received.wait()
            data = self.buffers[stream]
            assert data[: len(expected)] == expected
            del data[: len(expected)]

    def end_session(self):
        self.http.send_data(self.session, b"", end_stream=True)
        self.transmit()


async def run(port, cert):
    def client():
        configuration = QuicConfiguration(
            alpn_protocols=H3_ALPN, is_client=True, max_datagram_frame_size=65536,
            server_name="localhost",
        )
        configuration.load_verify_locations(cadata=ssl.DER_cert_to_PEM_cert(cert).encode())
        return connect("127.0.0.1", port, configuration=configuration, create_protocol=Client)

    async with client() as bad:
        assert await bad.start(port, b"/status", token=None) == 401
    print("aioquic", version("aioquic"), "verified TLS and pre-upgrade token refusal")

    async with client() as foreign, client() as listed:
        assert await foreign.start(port, b"/status", origin=b"https://evil.example") == 403
        assert await listed.start(port, b"/status", origin=b"https://client.example") == 200
    print("a browser Origin must be listed")

    async with client() as status, client() as echo:
        assert await status.start(port, b"/status") == 200
        assert await echo.start(port, b"/echo", method=b"POST") == 200
        ordered = echo.stream()
        for start in range(0, 10_000, 100):
            values = [str(i).encode() for i in range(start, start + 100)]
            echo.send(ordered, values)
            await echo.read(ordered, values)
        print("10,000 distinct messages round-tripped in order on one bidirectional stream")

        echo._transport.pause_reading()
        try:
            burst = [b"a" * 8192] * 140
            echo.send(ordered, burst)
            await asyncio.sleep(0.1)
            assert await asyncio.wait_for(status.datagram(), timeout=2) == 0
        finally:
            echo._transport.resume_reading()
        await echo.read(ordered, burst)
    print("a paused reader with a 1.09 MiB burst did not block another session")

    async with client() as status, client() as waiting:
        assert await status.start(port, b"/status") == 200
        assert await status.datagram() == 0
        assert await waiting.start(port, b"/wait") == 200
        waiting.send(waiting.stream(), [b""])
        for _ in range(20):
            if await status.datagram() == 1:
                break
            await asyncio.sleep(0.01)
        else:
            raise AssertionError("second session did not dispatch its handler")
        waiting.end_session()
        await waiting.closed.wait()
    print("HTTP datagrams worked while another session had a pending handler")

    async with client() as query:
        assert await query.start(port, b"/query", method=b"QUERY") == 200
        ordered = query.stream()
        query.send(ordered, [b'{"q": 1}'])
        await query.read(ordered, [b'{"q": 1}'])
        query.http.send_datagram(query.session, b"42")
        query.transmit()
        assert await asyncio.wait_for(query.datagrams.get(), timeout=2) == b"\x00\xc842"
    print("a QUERY session answered on a stream and in a datagram")


async def main():
    async with asyncio.timeout(20):
        await run(int(sys.argv[1]), bytes.fromhex(sys.argv[2]))


asyncio.run(main())
