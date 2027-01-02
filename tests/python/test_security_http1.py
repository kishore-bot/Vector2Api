"""HTTP/1.1 framing on a raw socket: what the first request of a connection is
refused for, every later request is refused for too, and nothing that was sent as
a body runs as a request of its own."""

import asyncio
import socket
import ssl
from dataclasses import dataclass

from conftest import TCP
from vector2 import App, command, query, unit

SEEN: list[str] = []


@dataclass
class Note:
    text: str


@unit(path="/")
class Room:
    @query(path="/plain", public=True)
    def plain(self) -> str:
        SEEN.append("plain")
        return "here"

    @query(path="/smuggled", public=True)
    def smuggled(self) -> str:
        SEEN.append("smuggled")
        return "run"

    @command(path="/echo", public=True)
    def echo(self, note: Note) -> str:
        SEEN.append("echo")
        return note.text


HOST = "Host: a"
BODY = b'{"text":"x"}'
SIZE = b"%x" % len(BODY)
JSON = "Content-Type: application/json"
HIDDEN = b"GET /smuggled HTTP/1.1\r\nHost: a\r\n\r\n"


def message(line, *fields, body=b""):
    return "\r\n".join([line, *fields, "", ""]).encode() + body


def chunked(data):
    return b"%x\r\n%s\r\n0\r\n\r\n" % (len(data), data)


def talk(port, payload):
    """Everything the server says until it closes or is quiet for a second."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        wire.sendall(payload)
        wire.settimeout(1)
        got = b""
        try:
            while part := wire.recv(65536):
                got += part
        except (TimeoutError, ConnectionError, ssl.SSLError):
            pass
    return [int(part[:3]) for part in got.split(b"HTTP/1.1 ")[1:]]


POST = "POST /echo HTTP/1.1"
LENGTH = f"Content-Length: {len(BODY)}"
ATTACKS = {
    "two hosts": message("GET /plain HTTP/1.1", HOST, "Host: b"),
    "no host": message("GET /plain HTTP/1.1"),
    "equal lengths": message(POST, HOST, JSON, LENGTH, LENGTH, body=BODY),
    "other lengths": message(POST, HOST, JSON, LENGTH, "Content-Length: 1", body=BODY),
    "length list": message(POST, HOST, JSON, f"Content-Length: {len(BODY)}, {len(BODY)}", body=BODY),
    "signed length": message(POST, HOST, JSON, f"Content-Length: +{len(BODY)}", body=BODY),
    "length and chunked": message(POST, HOST, JSON, "Content-Length: 4", "Transfer-Encoding: chunked",
                                  body=chunked(BODY)) + HIDDEN,
    "chunked and length": message(POST, HOST, JSON, "Transfer-Encoding: chunked", "Content-Length: 4",
                                  body=chunked(BODY)) + HIDDEN,
    "two encodings": message(POST, HOST, JSON, "Transfer-Encoding: identity", "Transfer-Encoding: chunked",
                             body=chunked(BODY)),
    "chunked not last": message(POST, HOST, JSON, "Transfer-Encoding: chunked, identity", body=chunked(BODY)),
    "unknown encoding": message(POST, HOST, JSON, "Transfer-Encoding: xchunked", body=chunked(BODY)),
    "space before colon": message(POST, HOST, JSON, f"Content-Length : {len(BODY)}", body=BODY),
    "folded field": message("GET /plain HTTP/1.1", HOST, "X-A: 1", " Content-Length: 5"),
    "nul in value": message("GET /plain HTTP/1.1", HOST, "X-A: 1\0"),
    "bare return": message("GET /plain HTTP/1.1", HOST, "X-A: 1\rContent-Length: 40"),
    "chunk size sign": message(POST, HOST, JSON, "Transfer-Encoding: chunked", body=b"+" + SIZE + b"\r\n" + BODY + b"\r\n0\r\n\r\n"),
    "chunk size huge": message(POST, HOST, JSON, "Transfer-Encoding: chunked", body=b"1" * 20 + b"\r\n" + BODY),
    "chunk bare newline": message(POST, HOST, JSON, "Transfer-Encoding: chunked", body=SIZE + b"\n" + BODY + b"\r\n0\r\n\r\n"),
    "chunk without end": message(POST, HOST, JSON, "Transfer-Encoding: chunked", body=SIZE + b"\r\n" + BODY + b"XX0\r\n\r\n"),
}

ONE_REQUEST = {"equal lengths", "length and chunked", "chunked and length"}


async def test_framing_of_every_request_of_a_connection(serving):
    async with serving(App(Room, config=TCP)) as (client, _):
        good = message("GET /plain HTTP/1.1", HOST)
        assert await asyncio.to_thread(talk, client.port, good + good) == [200, 200]
        post = message(POST, HOST, JSON, LENGTH, body=BODY)
        assert await asyncio.to_thread(talk, client.port, post + good) == [200, 200]
        for name, attack in ATTACKS.items():
            SEEN.clear()
            assert await asyncio.to_thread(talk, client.port, attack) == [400], name
            assert SEEN == [], name
            SEEN.clear()
            later = await asyncio.to_thread(talk, client.port, good + attack)
            # Hyper takes these two forms of a later request, as RFC 9112 6.3 lets it:
            # equal lengths are one length, and chunked wins over a length, after which
            # the connection is closed. Neither runs what follows as a request.
            if name in ONE_REQUEST:
                assert (later, SEEN) == ([200, 200], ["plain", "echo"]), name
            else:
                assert (later, SEEN) == ([200, 400], ["plain"]), name
