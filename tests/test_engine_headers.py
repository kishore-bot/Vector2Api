"""Per-response headers and status from Python: `Reply`, `@after` middleware, and the web settings
(CORS, sessions, compression, versions) that are wired onto the same hook.

The first tests need no server. The rest run against the real HTTP/3 server, with curl as the client.
"""

import asyncio
import datetime as dt
from dataclasses import dataclass

import pytest

from vector2 import App, Reply, Request, after, query, raw, unit, versioned
from vector2.core.errors import Invalid
from vector2.core.reply import as_reply, checked_header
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


def serve(app, tls, main):
    """Runs `main(server)` against a running app."""

    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


# ---- No server needed -------------------------------------------------------------------------


@pytest.mark.parametrize("name, value", [
    ("Set-Cookie", "a=b; Path=/"),
    ("X-Trace", "one"),
    ("Vary", "Origin, Accept-Encoding"),
    ("Content-Length", "3"),
])
def test_allowed_headers_are_lower_cased(name, value):
    assert checked_header(name, value) == (name.lower(), value)


@pytest.mark.parametrize("name, value", [
    ("Connection", "close"),
    ("transfer-encoding", "chunked"),
    ("x-bad", "one\r\ntwo"),
    ("x-bad", "nul\x00"),
    ("bad name", "x"),
    (":status", "200"),
])
def test_refused_headers_say_why(name, value):
    with pytest.raises(Invalid):
        checked_header(name, value)


def test_a_reply_checks_status_and_body():
    assert Reply().status == 200
    with pytest.raises(Invalid):
        Reply(status=99)
    with pytest.raises(Invalid):
        Reply(status=600)
    with pytest.raises(Invalid):
        Reply(status=204, body=b"x")
    with pytest.raises(Invalid):
        Reply(body="text")


def test_reply_json_and_header_helpers():
    reply = Reply.json({"a": 1}, status=201).with_header("X-One", "1").with_header("x-one", "2")
    assert reply.body is None and reply.value == {"a": 1} and reply.status == 201
    assert reply.header("X-ONE") == "1"
    assert Reply.of(reply) is reply
    assert Reply.of([1]).value == [1]


def test_a_plain_value_becomes_json_as_before():
    reply = as_reply({"x": 1})
    assert reply.body is None and reply.value == {"x": 1} and reply.headers == ()


def test_request_header_lookup_ignores_case():
    request = Request.from_parts(("GET", "/a", "b=1", ((b"origin", b"https://a.example"),), b""))
    assert request.header("Origin") == "https://a.example"
    assert request.header("missing") is None


# ---- Against the HTTP/3 server ----------------------------------------------------------------


@dataclass
class Plain:
    ok: bool


@unit(path="/out")
class Out:
    @raw("GET", "/cookie", public=True)
    def cookie(self, request: Request) -> Reply:
        return Reply(
            200,
            (("set-cookie", "theme=dark; Path=/"), ("vary", "Accept"), ("content-type", "text/html")),
            b"<p>hi</p>",
        )

    @raw("GET", "/gone", public=True)
    def gone(self, request: Request) -> Reply:
        return Reply(410, (("x-reason", "retired"),), b"")

    @query(public=True)
    def plain(self) -> Plain:
        return Plain(True)


async def sunset(call, outcome):
    if outcome.error is None:
        outcome.result = Reply.of(outcome.result).with_header("Sunset", "Wed, 01 Jul 2026 00:00:00 GMT")


def test_a_raw_route_sends_its_status_headers_and_body(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "GET", "/out/cookie")
        assert status == 200
        assert headers["set-cookie"] == ["theme=dark; Path=/"]
        assert headers["vary"] == ["Accept"]
        assert headers["content-type"] == ["text/html"]
        assert body == b"<p>hi</p>"
        assert (await call(tls, server.port, "GET", "/out/gone"))[0] == 410

    serve(App(Out, tokens={}), tls, main)


def test_after_middleware_adds_a_header_to_a_plain_answer(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "GET", "/out/plain")
        assert status == 200
        assert headers["sunset"] == ["Wed, 01 Jul 2026 00:00:00 GMT"]
        assert body == b'{"ok":true}'

    serve(App(Out, tokens={}, middleware=[after(sunset)]), tls, main)


def test_cors_is_off_without_settings(tls):
    async def main(server):
        _, headers, _ = await call(tls, server.port, "GET", "/out/plain", "-H", "Origin: https://app.example")
        assert "access-control-allow-origin" not in headers

    serve(App(Out, tokens={}), tls, main)


def test_cors_answers_a_listed_origin_and_its_preflight(tls):
    settings = {"cors": {"origins": ["https://app.example"], "methods": ["GET", "POST"], "headers": ["content-type"]}}

    async def main(server):
        _, headers, _ = await call(tls, server.port, "GET", "/out/plain", "-H", "Origin: https://app.example")
        assert headers["access-control-allow-origin"] == ["https://app.example"]
        status, headers, _ = await call(
            tls, server.port, "OPTIONS", "/out/plain",
            "-H", "Origin: https://app.example", "-H", "Access-Control-Request-Method: POST",
        )
        assert status == 204
        assert headers["access-control-allow-methods"] == ["GET, POST"]
        refused = await call(
            tls, server.port, "OPTIONS", "/out/plain",
            "-H", "Origin: https://evil.example", "-H", "Access-Control-Request-Method: POST",
        )
        assert refused[0] == 403

    serve(App(Out, tokens={}, config=settings), tls, main)


@versioned(1, deprecated=dt.date(2026, 1, 1))
@unit(path="/hello")
class Hello:
    @query(public=True)
    def greet(self) -> str:
        return "hi"


def test_a_deprecated_version_says_so(tls):
    async def main(server):
        status, headers, _ = await call(tls, server.port, "GET", "/v1/hello/greet")
        assert status == 200
        assert headers["deprecation"][0].startswith("@")

    serve(App(Hello, tokens={}), tls, main)
