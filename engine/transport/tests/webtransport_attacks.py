"""A hostile aioquic client for the WebTransport attack test: wrong starts, huge and broken
messages, floods, connections that just leave. Each one must be cut, and give its seat back."""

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
        self.status = {}
        self.data = bytearray()
        self.capsules = bytearray()
        self.arrived = asyncio.Event()
        self.session = None
        self.ended = False

    def quic_event_received(self, event):
        for item in self.http.handle_event(event):
            if isinstance(item, HeadersReceived):
                self.status[item.stream_id] = int(dict(item.headers)[b":status"])
            elif isinstance(item, WebTransportStreamDataReceived):
                self.data.extend(item.data)
            elif isinstance(item, DataReceived):
                self.capsules.extend(item.data)
                self.ended |= item.stream_ended
        self.arrived.set()

    async def until(self, ready):
        async with asyncio.timeout(10):
            while not ready():
                self.arrived.clear()
                await self.arrived.wait()

    def ask(self, port):
        stream = self._quic.get_next_available_stream_id()
        self.http.send_headers(stream, [
            (b":method", b"CONNECT"), (b":scheme", b"https"), (b":authority", f"localhost:{port}".encode()),
            (b":path", b"/echo"), (b":protocol", b"webtransport"), (b"origin", b"https://client.example"),
        ])
        self.transmit()
        return stream

    async def start(self, port):
        self.session = self.ask(port)
        await self.until(lambda: self.session in self.status)
        return self.status[self.session]

    def raw(self, stream, data):
        self._quic.send_stream_data(stream, data)
        self.transmit()

    async def echoes(self, stream, body):
        before = len(self.data)
        message = struct.pack("!I", BINARY | len(body)) + body
        self.raw(stream, message)
        await self.until(lambda: len(self.data) >= before + len(message))
        assert self.data[before:] == message

    async def closed_with(self, code):
        await self.until(lambda: len(self.capsules) >= 8)
        assert bytes(self.capsules[:2]) == b"\x68\x43", bytes(self.capsules[:8])
        assert struct.unpack("!I", self.capsules[4:8])[0] == code, bytes(self.capsules[:8])


def client(port, cert):
    configuration = QuicConfiguration(
        alpn_protocols=H3_ALPN, is_client=True, max_datagram_frame_size=65536, server_name="localhost",
    )
    configuration.load_verify_locations(cadata=ssl.DER_cert_to_PEM_cert(cert).encode())
    return connect("127.0.0.1", port, configuration=configuration, create_protocol=Client)


async def wrong_session(c, port):
    c.raw(c.http.create_webtransport_stream(c.session + 4), b"")
    await c.closed_with(1002)


async def huge_message(c, port):
    stream = c.http.create_webtransport_stream(c.session)
    c.raw(stream, struct.pack("!I", BINARY | (BINARY - 1)) + b"x" * 100)
    await c.closed_with(1009)


async def text_that_is_none(c, port):
    stream = c.http.create_webtransport_stream(c.session)
    c.raw(stream, struct.pack("!I", 2) + b"\xff\xfe")
    await c.closed_with(1007)


async def half_a_start(c, port):
    c.raw(c._quic.get_next_available_stream_id(), b"\x40")


async def half_a_message(c, port):
    stream = c.http.create_webtransport_stream(c.session)
    c.raw(stream, b"\x00\x00")


async def no_stream(c, port):
    return


async def endless_capsule(c, port):
    c.http.send_data(c.session, b"\x17\x80\x10\x00\x00" + b"x" * 5000, end_stream=False)
    c.transmit()
    # The server closes the session: its CONNECT stream ends.
    await c.until(lambda: c.ended)


async def floods(c, port):
    stream = c.http.create_webtransport_stream(c.session)
    await c.echoes(stream, b"one")
    for _ in range(500):
        c._quic.send_datagram_frame(b"\x00" + b"d" * 1000)
    for _ in range(20):
        c.raw(c.http.create_webtransport_stream(c.session), b"more")
        c.raw(c.http.create_webtransport_stream(c.session, is_unidirectional=True), b"more")
    second = c.ask(port)
    await c.echoes(stream, b"still there")
    # A connection carries one session: a second one is not opened.
    assert c.status.get(second) != 200, c.status


ATTACKS = [wrong_session, huge_message, text_that_is_none, half_a_start, half_a_message, no_stream,
           endless_capsule, floods]


async def run(port, cert, rounds):
    # One address may hold 4 of the 64 seats: a seat that stayed taken would show soon.
    for number in range(rounds):
        attack = ATTACKS[number % len(ATTACKS)]
        async with client(port, cert) as c:
            assert await c.start(port) == 200, (number, attack.__name__, c.status)
            await attack(c, port)
    held, open_ = [], []
    for _ in range(4):
        # Kept: a context that is collected closes its connection.
        open_.append(client(port, cert))
        held.append(await open_[-1].__aenter__())
        assert await held[-1].start(port) == 200, "a seat was not given back"
    async with client(port, cert) as fifth:
        assert await fifth.start(port) != 200, "one address holds more than its seats"
    for c in held:
        await c.echoes(c.http.create_webtransport_stream(c.session), b"ok")
        c.close()


async def main():
    async with asyncio.timeout(float(sys.argv[4])):
        await run(int(sys.argv[1]), bytes.fromhex(sys.argv[2]), int(sys.argv[3]))


asyncio.run(main())
