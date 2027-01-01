"""Header splitting: every way an app sets a header, with text of a client that ends a line.
No answer gets a header or a body that the app did not write."""

import asyncio
import socket
import ssl
from dataclasses import dataclass
from urllib.parse import quote

from conftest import TCP
from vector2 import App, Created, File, Header, Redirect, Reply, Request, SetCookie, command, query, raw, unit


@dataclass
class Out:
    ok: bool


@dataclass
class Made:
    id: str


@unit(path="/h")
class Set:
    @command(path="/value", public=True)
    async def value(self, text: str) -> Reply[Out]:
        return Reply(Out(True), headers=[Header("X-Shop", text)])

    @command(path="/name", public=True)
    async def name(self, text: str) -> Reply[Out]:
        return Reply(Out(True), headers=[Header(text, "a")])

    @command(path="/cookie", public=True)
    async def cookie(self, text: str) -> Reply[Out]:
        return Reply(Out(True), cookies=[SetCookie("theme", text)])

    @command(path="/cookie-name", public=True)
    async def cookie_name(self, text: str) -> Reply[Out]:
        return Reply(Out(True), cookies=[SetCookie(text, "a")])

    @command(path="/cookie-path", public=True)
    async def cookie_path(self, text: str) -> Reply[Out]:
        return Reply(Out(True), cookies=[SetCookie("theme", "a", path=text)])

    @command(path="/cookie-domain", public=True)
    async def cookie_domain(self, text: str) -> Reply[Out]:
        return Reply(Out(True), cookies=[SetCookie("theme", "a", domain=text)])

    @query(path="/redirect", public=True)
    async def redirect(self, text: str) -> Redirect:
        return Redirect("/h/" + text)

    @query(path="/file", public=True)
    async def file(self, text: str) -> File:
        return File.of(b"x", text)

    @command(path="/created", public=True, success=Created(location="/h/{id}"))
    async def created(self, id: str) -> Made:
        return Made(id)

    @raw
    @command(path="/raw", public=True)
    async def raw(self, request: Request) -> Reply[bytes]:
        return Reply(b"", media=request.body.decode())


ENDS = ["a\r\nX-Injected: 1", "a\nX-Injected: 1", "a\rX-Injected: 1", "a\r\n\r\nINJECTED", "a\x00b", "a\u2028b",
        'a"; X-Injected=1', "a\u010d\u010aX-Injected: 1"]
PATHS = ["value", "name", "cookie", "cookie-name", "cookie-path", "cookie-domain", "redirect", "file", "created", "raw"]


def answer(port, method, target, body=b""):
    """The answer as the bytes of the wire."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    head = f"{method} {target} HTTP/1.1\r\nHost: a\r\nConnection: close\r\n"
    head += f"Content-Type: application/octet-stream\r\nContent-Length: {len(body)}\r\n\r\n"
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        wire.sendall(head.encode() + body)
        got = b""
        try:
            while part := wire.recv(65536):
                got += part
        except (ConnectionError, ssl.SSLError):
            pass
    return got


async def test_no_way_to_set_a_header_splits_the_answer(serving):
    async with serving(App(Set, config=TCP)) as (client, _):
        # The ways are there: plain text arrives.
        got = await asyncio.to_thread(answer, client.port, "POST", "/h/value?text=plain")
        assert b"x-shop: plain" in got.lower(), got
        for path in ["cookie?text=plain", "file?text=plain", "redirect?text=plain"]:
            method = "POST" if path.startswith("cookie") else "GET"
            got = await asyncio.to_thread(answer, client.port, method, f"/h/{path}")
            assert got.split()[1] in (b"200", b"303"), (path, got)
        for path in PATHS:
            for text in ENDS:
                field = "id" if path == "created" else "text"
                method = "GET" if path in ("redirect", "file") else "POST"
                target = f"/h/{path}" if path == "raw" else f"/h/{path}?{field}={quote(text)}"
                got = await asyncio.to_thread(answer, client.port, method, target, text.encode() if path == "raw" else b"")
                head, _, body = got.partition(b"\r\n\r\n")
                lines = head.split(b"\r\n")
                assert lines[0].startswith(b"HTTP/1.1 "), (path, text, got)
                assert not any(line.lower().startswith(b"x-injected") for line in lines), (path, text, head)
                assert not any(b"\r" in line or b"\n" in line or b"\x00" in line for line in lines), (path, text, head)
                assert b"INJECTED" not in body or body.startswith(b"{"), (path, text, body)
