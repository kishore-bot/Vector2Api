"""Raw routes and the extra methods (HEAD, OPTIONS, PROPFIND, MKCOL, COPY, MOVE) behind the real HTTP/3 server.

curl is the client. Each answer is read with its status line and headers.
"""

import asyncio

import pytest

from vector2 import App, Caller, Reply, Request, query, raw, unit
from vector2.core.osfs import selector_loop_factory


async def call(tls, port, method, path, *options, token=None):
    """Sends one request and returns (status, headers, body) with lower-case header names."""
    flags = ["-I"] if method == "HEAD" else ["-i", "-X", method]
    process = await tls.start(port, path, *flags, *options, token=token)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers: dict[str, list[str]] = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers.setdefault(name.lower(), []).append(value.strip())
    return status, headers, body


@unit(path="/dav")
class Files:
    @raw("PROPFIND", "/{name}", public=True)
    async def listing(self, request: Request) -> Reply:
        text = f"{request.method} {request.path} {request.query}"
        return Reply(207, (("content-type", "application/xml"),), text.encode())

    @raw("MKCOL", "/{name}", public=True)
    def make(self, request: Request) -> Reply:
        return Reply(201)

    @raw("COPY", "/{name}", public=True)
    def copy(self, request: Request) -> Reply:
        return Reply(204)

    @raw("MOVE", "/{name}", public=True)
    def move(self, request: Request) -> Reply:
        return Reply(204)

    @raw("OPTIONS", "/cors", public=True)
    def options(self, request: Request) -> Reply:
        return Reply(204, (("allow", "OPTIONS, GET"),))

    @raw("POST", "/echo", public=True)
    def echo(self, request: Request) -> Reply:
        return Reply(200, (("content-type", "application/octet-stream"),), request.body)

    @raw("GET", "/probe", public=True)
    def probe(self, request: Request) -> Reply:
        return Reply.json({"probe": request.header("x-probe"), "method": request.method})


@unit(path="/plain")
class Plain:
    @query(public=True)
    def hello(self) -> str:
        return "hi"


@unit(path="/private")
class Private:
    @raw("PROPFIND", "/{name}", allow="files:read")
    def listing(self, request: Request) -> Reply:
        return Reply(207)


def serve(app, tls, main):
    """Runs `main(server)` against a running app."""

    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def test_extra_methods_reach_their_raw_routes(tls):
    async def main(server):
        port = server.port
        status, headers, body = await call(tls, port, "PROPFIND", "/dav/a.txt?depth=1")
        assert status == 207
        assert headers["content-type"] == ["application/xml"]
        assert body == b"PROPFIND /dav/a.txt depth=1"
        assert (await call(tls, port, "MKCOL", "/dav/folder"))[0] == 201
        assert (await call(tls, port, "COPY", "/dav/a.txt"))[0] == 204
        assert (await call(tls, port, "MOVE", "/dav/a.txt"))[0] == 204
        status, headers, body = await call(tls, port, "OPTIONS", "/dav/cors")
        assert (status, headers["allow"]) == (204, ["OPTIONS, GET"])

    serve(App(Files, tokens={}), tls, main)


def test_raw_body_arrives_as_bytes(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "POST", "/dav/echo", "--data-binary", "hello")
        assert status == 200
        assert headers["content-type"] == ["application/octet-stream"]
        assert body == b"hello"

    serve(App(Files, tokens={}), tls, main)


def test_request_headers_reach_a_raw_route(tls):
    async def main(server):
        status, _, body = await call(tls, server.port, "GET", "/dav/probe", "-H", "X-Probe: yes")
        assert status == 200
        assert body == b'{"probe":"yes","method":"GET"}'

    serve(App(Files, tokens={}), tls, main)


def test_head_is_answered_by_the_get_route_without_a_body(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "HEAD", "/plain/hello")
        assert status == 200
        assert body == b""

    serve(App(Plain, tokens={}), tls, main)


def test_a_method_that_no_route_serves_is_refused_with_allow(tls):
    async def main(server):
        status, headers, _ = await call(tls, server.port, "PROPFIND", "/plain/hello")
        assert status == 405
        assert "allow" in headers

    serve(App(Plain, tokens={}), tls, main)


def test_a_raw_route_keeps_bearer_and_permission_checks(tls):
    async def main(server):
        status, _, _ = await call(tls, server.port, "PROPFIND", "/private/x")
        assert status == 401

    serve(App(Private, tokens={"demo-blue": Caller("blue")}), tls, main)


def test_raw_method_names_are_checked_when_declared():
    with pytest.raises(ValueError, match="raw route uses one of"):
        raw("TRACE", "/x")
