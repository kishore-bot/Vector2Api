"""Independent aioquic client for the WebTransport interoperability test."""

import asyncio
import ssl
import struct
import sys

from aioquic.asyncio import QuicConnectionProtocol, connect
from aioquic.h3.connection import H3_ALPN, H3Connection
from aioquic.h3.events import DataReceived, HeadersReceived, WebTransportStreamDataReceived
from aioquic.quic.configuration import QuicConfiguration

BINARY = 1 << 31


class Client(QuicConnectionProtocol):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.http = H3Connection(self._quic, enable_webtransport=True)
        self.headers = asyncio.Queue(1)
        self.arrived = asyncio.Event()
        self.data = bytearray()
        self.capsules = bytearray()

    def quic_event_received(self, event):
        for item in self.http.handle_event(event):
            if isinstance(item, HeadersReceived):
                self.headers.put_nowait(int(dict(item.headers)[b":status"]))
            elif isinstance(item, WebTransportStreamDataReceived):
                self.data.extend(item.data)
            elif isinstance(item, DataReceived):
                self.capsules.extend(item.data)
            self.arrived.set()

    async def start(self, port, path, origin=None):
        self.session = self._quic.get_next_available_stream_id()
        headers = [
            (b":method", b"CONNECT"),
            (b":scheme", b"https"),
            (b":authority", f"localhost:{port}".encode()),
            (b":path", path),
            (b":protocol", b"webtransport"),
        ]
        if origin:
            headers.append((b"origin", origin))
        self.http.send_headers(self.session, headers)
        self.transmit()
        return await self.headers.get()

    def send(self, stream, body):
        self._quic.send_stream_data(stream, struct.pack("!I", BINARY | len(body)) + body)
        self.transmit()

    async def until(self, ready):
        while not ready():
            self.arrived.clear()
            await self.arrived.wait()


async def run(port, cert):
    def client():
        configuration = QuicConfiguration(
            alpn_protocols=H3_ALPN, is_client=True, max_datagram_frame_size=65536,
            server_name="localhost",
        )
        configuration.load_verify_locations(cadata=ssl.DER_cert_to_PEM_cert(cert).encode())
        return connect("127.0.0.1", port, configuration=configuration, create_protocol=Client)

    async with client() as foreign:
        assert await foreign.start(port, b"/echo", origin=b"https://evil.example") == 403

    async with client() as own:
        assert await own.start(port, b"/echo", origin=f"https://localhost:{port}".encode()) == 200

    async with client() as echo:
        assert await echo.start(port, b"/echo", origin=b"https://client.example") == 200
        stream = echo.http.create_webtransport_stream(echo.session)
        for body in (b"one", b"two"):
            echo.send(stream, body)
        expected = b"".join(struct.pack("!I", BINARY | 3) + body for body in (b"one", b"two"))
        await echo.until(lambda: len(echo.data) >= len(expected))
        assert echo.data == expected
        echo.send(stream, b"close")
        # CLOSE_WEBTRANSPORT_SESSION with the code 4000.
        await echo.until(lambda: len(echo.capsules) >= 8)
        assert bytes(echo.capsules[:8]) == b"\x68\x43\x40\x04" + struct.pack("!I", 4000)


async def main():
    async with asyncio.timeout(20):
        await run(int(sys.argv[1]), bytes.fromhex(sys.argv[2]))


asyncio.run(main())
