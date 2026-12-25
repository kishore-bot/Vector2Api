"""The TLS TCP listener against clients that misbehave on purpose."""

import asyncio
import contextlib
import io
import os
import socket
import ssl
import struct
import sys
import time

import pytest
from conftest import until

from vector2 import App, Limits, query, unit

linux = pytest.mark.skipif(sys.platform != "linux", reason="needs Linux descriptors and /proc")


@unit(path="/")
class Operations:
    @query(public=True, path="/health")
    def health(self) -> bool:
        return True


async def curl(tls, port, path, protocol):
    command = tls.curl(port, path, "-w", "\n%{http_code} %{http_version}")
    command[command.index("--http3-only")] = protocol
    process = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
    out, _ = await process.communicate()
    body, _, result = out.rpartition(b"\n")
    status, version = result.split()
    return int(status), version.decode(), body


class RawH2:
    """An HTTP/2 client written by hand, so it can break the rules a library keeps."""

    def __init__(self, port, window):
        context = ssl.create_default_context()
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        context.set_alpn_protocols(["h2"])
        raw = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.sock = context.wrap_socket(raw, server_hostname="localhost")
        assert self.sock.selected_alpn_protocol() == "h2"
        # SETTINGS_INITIAL_WINDOW_SIZE (4): how much body the server may send per stream.
        self.sock.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" + self.frame(4, 0, 0, struct.pack(">HI", 4, window)))
        self.buffer = b""

    @staticmethod
    def frame(kind, flags, stream, payload=b""):
        return struct.pack(">I", len(payload))[1:] + bytes([kind, flags]) + struct.pack(">I", stream) + payload

    def get(self, stream, path):
        # HPACK literal fields without indexing and without Huffman coding.
        fields = [(b":method", b"GET"), (b":scheme", b"https"), (b":authority", b"localhost"), (b":path", path)]
        block = b"".join(b"\x00" + bytes([len(n)]) + n + bytes([len(v)]) + v for n, v in fields)
        self.sock.sendall(self.frame(1, 0x5, stream, block))  # END_STREAM | END_HEADERS

    def serve(self, seconds):
        """Reads frames, answers SETTINGS and PING like a live peer, and never
        grants window. Returns True when the server closed the connection."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.sock.settimeout(max(0.01, end - time.monotonic()))
            try:
                data = self.sock.recv(65536)
            except TimeoutError:
                return False
            except OSError:
                return True
            if not data:
                return True
            self.buffer += data
            while len(self.buffer) >= 9:
                size = int.from_bytes(self.buffer[:3])
                if len(self.buffer) < 9 + size:
                    break
                kind, flags = self.buffer[3], self.buffer[4]
                payload = self.buffer[9:9 + size]
                self.buffer = self.buffer[9 + size:]
                with contextlib.suppress(OSError):
                    if kind == 4 and not flags & 1:
                        self.sock.sendall(self.frame(4, 1, 0))
                    elif kind == 6 and not flags & 1:
                        self.sock.sendall(self.frame(6, 1, 0, payload))
        return False

    def close(self):
        self.sock.close()


@linux
async def test_the_listener_survives_running_out_of_descriptors(tls):
    import resource

    app = App(Operations, config={"server": {"http_tcp": True}})
    async with app.serve(**tls.files) as server:
        assert await curl(tls, server.port, "/health", "--http2") == (200, "2", b"true")
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        client = socket.socket()
        client.setblocking(False)
        fillers = []
        try:
            used = max(int(fd) for fd in os.listdir("/proc/self/fd"))
            resource.setrlimit(resource.RLIMIT_NOFILE, (used + 8, hard))
            with contextlib.suppress(OSError):
                while True:
                    fillers.append(os.open("/dev/null", os.O_RDONLY))
            # The kernel queues the connection. Accepting it fails with EMFILE.
            with contextlib.suppress(BlockingIOError):
                client.connect(("127.0.0.1", server.port))
            time.sleep(0.3)
        finally:
            for fd in fillers:
                os.close(fd)
            resource.setrlimit(resource.RLIMIT_NOFILE, (soft, hard))
            client.close()
        assert await curl(tls, server.port, "/health", "--http2") == (200, "2", b"true")


@linux
async def test_an_http2_peer_that_grants_no_window_is_cut_off(tls):
    app = App(Operations, config={"server": {"http_tcp": True}}, limits=Limits(write_timeout=0.5))
    async with app.serve(**tls.files) as server:
        peer = await asyncio.to_thread(RawH2, server.port, 0)
        try:
            for stream in range(1, 33, 2):
                await asyncio.to_thread(peer.get, stream, b"/health")
            reading = asyncio.create_task(asyncio.to_thread(peer.serve, 8))
            # Each answer waits for window that never comes, and holds its place.
            await until(lambda: server.stats().in_flight == 16, 5)
            assert await reading, "the server must close a connection whose peer never takes the answers"
            await until(lambda: server.stats().in_flight == 0, 5)
        finally:
            peer.close()
        assert await curl(tls, server.port, "/health", "--http2") == (200, "2", b"true")



@linux
async def test_an_http2_client_that_starts_with_100_requests_keeps_its_connection(tls):
    """A client may send that many before it knows how many are allowed. The rest is refused one by one."""
    app = App(Operations, config={"server": {"http_tcp": True}})
    async with app.serve(**tls.files) as server:
        peer = await asyncio.to_thread(RawH2, server.port, 65535)
        try:
            whole, peer.sock = peer.sock, io.BytesIO()
            peer.sock.sendall = peer.sock.write
            for stream in range(1, 200, 2):
                peer.get(stream, b"/health")
            requests, peer.sock = peer.sock.getvalue(), whole
            peer.sock.sendall(requests)
            assert not await asyncio.to_thread(peer.serve, 1), "the server closed the connection"
            served = server.stats().served
            assert served >= 32
            await asyncio.to_thread(peer.get, 201, b"/health")
            assert not await asyncio.to_thread(peer.serve, 0.5)
            assert server.stats().served == served + 1
        finally:
            peer.close()


@linux
async def test_an_idle_http2_connection_is_closed_even_when_it_answers_pings(tls):
    app = App(Operations, config={"server": {"http_tcp": True}}, limits=Limits(idle_timeout=0.5))
    async with app.serve(**tls.files) as server:
        peer = await asyncio.to_thread(RawH2, server.port, 65535)
        try:
            await asyncio.to_thread(peer.get, 1, b"/health")
            started = time.monotonic()
            assert await asyncio.to_thread(peer.serve, 8), "an idle connection must not stay open"
            assert time.monotonic() - started < 4
        finally:
            peer.close()


@linux
async def test_a_peer_that_takes_one_byte_and_stops_does_not_hold_the_connection(tls):
    limits = Limits(idle_timeout=0.5, write_timeout=0.5)
    app = App(Operations, config={"server": {"http_tcp": True}}, limits=limits)
    async with app.serve(**tls.files) as server:
        # One byte of window: Hyper hands the whole answer to h2 and drops it.
        peer = await asyncio.to_thread(RawH2, server.port, 1)
        try:
            await asyncio.to_thread(peer.get, 1, b"/health")
            assert await asyncio.to_thread(peer.serve, 8), "the connection must end"
        finally:
            peer.close()


@linux
async def test_a_large_http2_answer_still_arrives_whole(tls):
    @unit(path="/")
    class Large:
        @query(public=True, path="/large")
        def large(self) -> str:
            return "x" * 200_000

    app = App(Large, config={"server": {"http_tcp": True}})
    async with app.serve(**tls.files) as server:
        status, version, body = await curl(tls, server.port, "/large", "--http2")
        assert (status, version, len(body)) == (200, "2", 200_002)
