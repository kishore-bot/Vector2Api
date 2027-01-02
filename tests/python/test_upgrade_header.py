"""HTTP/1.1: a request that only offers another protocol is answered as it came, and
after a refused WebSocket the client may try again on the same connection."""

import asyncio
import base64
import os
import socket
import ssl

from conftest import TCP
from vector2 import App, Session, query, session, unit


@unit(path="/")
class Room:
    @query(path="/plain", public=True)
    def plain(self) -> str:
        return "here"

    @session(path="/talk", public=True)
    async def talk(self, session: Session[str, str]) -> None:
        async for line in session:
            await session.send(line)


class Wire:
    def __init__(self, port):
        context = ssl.create_default_context()
        context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
        self.port = port
        self.wire = context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10))

    def ask(self, path, *lines):
        """The status and the body of one answer; the connection stays open."""
        head = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{self.port}", *lines]
        self.wire.sendall(("\r\n".join(head) + "\r\n\r\n").encode())
        got = b""
        while b"\r\n\r\n" not in got:
            part = self.wire.recv(4096)
            assert part, got
            got += part
        head, _, body = got.partition(b"\r\n\r\n")
        sizes = [int(line.split(b":")[1]) for line in head.split(b"\r\n") if line.lower().startswith(b"content-length")]
        while sizes and len(body) < sizes[0]:
            body += self.wire.recv(4096)
        return int(head.split()[1]), body.decode()


def socket_lines():
    key = base64.b64encode(os.urandom(16)).decode()
    return "Connection: Upgrade", "Upgrade: websocket", "Sec-WebSocket-Version: 13", f"Sec-WebSocket-Key: {key}"


def one_connection(port):
    wire = Wire(port)
    # As `curl --http2` and some proxies send it.
    offers = ("Connection: Upgrade, HTTP2-Settings", "Upgrade: h2c", "HTTP2-Settings: AAMAAABkAAQAAP__")
    assert wire.ask("/plain", *offers) == (200, '"here"')
    assert wire.ask("/plain", "Connection: Upgrade", "Upgrade: TLS/1.2, foo/2") == (200, '"here"')
    for _ in range(2):
        assert wire.ask("/nothing", *socket_lines())[0] == 404
    assert wire.ask("/plain") == (200, '"here"')
    assert wire.ask("/talk", *socket_lines())[0] == 101
    wire.wire.close()


async def test_offers_and_a_second_try_on_one_connection(serving):
    async with serving(App(Room, config=TCP)) as (client, _):
        await asyncio.to_thread(one_connection, client.port)
