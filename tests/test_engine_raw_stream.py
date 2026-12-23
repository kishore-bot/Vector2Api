"""Raw routes over the real HTTP/3 server: streamed bodies, client cancel, path parameters and
the catch-all segment, HEAD Content-Length, and the WebDAV methods LOCK, UNLOCK and PROPPATCH.

curl is the client. `--path-as-is` keeps `..` and `.` segments, so the router sees them.
"""

import asyncio
import json

import pytest

from vector2 import App, Reply, Request, raw, unit
from vector2.core.osfs import selector_loop_factory

# Larger than the pipe's 64 KiB back-pressure mark, so the body needs several parts.
PAYLOAD = bytes(range(256)) * 400
STATE = {"pulled": 0, "closed": 0}


async def produce(data: bytes, step: int = 16 * 1024):
    for at in range(0, len(data), step):
        yield data[at:at + step]


async def endless():
    """Produces forever, and counts what it made and how it ended."""
    try:
        while True:
            STATE["pulled"] += 1
            yield b"x" * 4096
            await asyncio.sleep(0)
    finally:
        STATE["closed"] += 1


async def broken():
    raise RuntimeError("the producer fails before its first byte")
    yield b""  # makes this an async generator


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


@unit(path="/s")
class Streams:
    @raw("GET", "/body", public=True)
    def body(self, request: Request) -> Reply:
        return Reply(200, (("content-type", "application/octet-stream"),), produce(PAYLOAD))

    @raw("GET", "/endless", public=True)
    def forever(self, request: Request) -> Reply:
        return Reply(200, (("content-type", "application/octet-stream"),), endless())

    @raw("GET", "/broken", public=True)
    def fails(self, request: Request) -> Reply:
        return Reply(200, (("content-type", "application/octet-stream"),), broken())

    @raw("GET", "/files/{path:*}", public=True)
    def files(self, request: Request) -> Reply:
        return Reply.json({"params": list(request.params)})

    @raw("GET", "/item/{name}", public=True)
    def item(self, request: Request) -> Reply:
        return Reply.json({"params": list(request.params)})

    @raw("GET", "/plain", public=True)
    def plain(self, request: Request) -> Reply:
        return Reply(200, (), b"hello")

    @raw("GET", "/sized", public=True)
    def sized(self, request: Request) -> Reply:
        return Reply(200, (("content-length", "5"),), b"hello")

    @raw("LOCK", "/lock", public=True)
    def lock(self, request: Request) -> Reply:
        return Reply(200, (("lock-token", "<opaquelocktoken:demo>"),), b"locked")

    @raw("UNLOCK", "/lock", public=True)
    def unlock(self, request: Request) -> Reply:
        return Reply(204)

    @raw("PROPPATCH", "/lock", public=True)
    def proppatch(self, request: Request) -> Reply:
        return Reply(207, (("content-type", "application/xml"),), b"<multistatus/>")


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def test_streamed_body_arrives_intact(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "GET", "/s/body")
        assert status == 200
        assert headers["content-type"] == ["application/octet-stream"]
        assert body == PAYLOAD

    serve(App(Streams, tokens={}), tls, main)


def test_a_failure_before_the_first_byte_is_an_ordinary_500(tls):
    async def main(server):
        status, _, _ = await call(tls, server.port, "GET", "/s/broken")
        assert status == 500

    serve(App(Streams, tokens={}), tls, main)


def test_client_cancel_stops_the_producer(tls):
    async def main(server):
        STATE.update(pulled=0, closed=0)
        process = await tls.start(server.port, "/s/endless", "-i")
        first = await process.stdout.read(8192)
        assert first  # the stream has started
        process.kill()
        await process.wait()
        for _ in range(200):  # the engine notices the client left and cancels the producer
            if STATE["closed"]:
                break
            await asyncio.sleep(0.05)
        assert STATE["closed"] == 1
        made = STATE["pulled"]
        await asyncio.sleep(0.3)
        assert STATE["pulled"] == made  # nothing more is made once the client has gone

    serve(App(Streams, tokens={}), tls, main)


def test_catch_all_takes_a_deep_path_as_one_value(tls):
    async def main(server):
        status, _, body = await call(tls, server.port, "GET", "/s/files/a/b/c/d/e/f/g/h/i.txt")
        assert status == 200
        assert body == b'{"params":["a/b/c/d/e/f/g/h/i.txt"]}'

    serve(App(Streams, tokens={}), tls, main)


def test_path_parameters_are_decoded(tls):
    async def main(server):
        status, _, body = await call(tls, server.port, "GET", "/s/item/a%20b")
        assert (status, json.loads(body)) == (200, {"params": ["a b"]})
        status, _, body = await call(tls, server.port, "GET", "/s/files/my%20dir/x%C3%A9.txt")
        assert (status, json.loads(body)) == (200, {"params": ["my dir/x\u00e9.txt"]})

    serve(App(Streams, tokens={}), tls, main)


def test_traversal_in_the_catch_all_is_refused(tls):
    async def main(server):
        for path in ("/s/files/../secret", "/s/files/a/./b", "/s/files/a/%2e%2e/b", "/s/files/a%2Fb",
                     "/s/files/a//b"):
            status, _, _ = await call(tls, server.port, "GET", path, "--path-as-is")
            assert status == 404, path

    serve(App(Streams, tokens={}), tls, main)


def test_a_trailing_slash_on_the_catch_all_is_allowed(tls):
    async def main(server):
        status, _, body = await call(tls, server.port, "GET", "/s/files/docs/")
        assert (status, body) == (200, b'{"params":["docs"]}')

    serve(App(Streams, tokens={}), tls, main)


def test_head_keeps_the_content_length_of_the_body(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "HEAD", "/s/plain")
        assert status == 200
        assert headers["content-length"] == ["5"]
        assert body == b""
        status, headers, _ = await call(tls, server.port, "HEAD", "/s/sized")
        assert (status, headers["content-length"]) == (200, ["5"])

    serve(App(Streams, tokens={}), tls, main)


def test_lock_unlock_and_proppatch_reach_their_raw_routes(tls):
    async def main(server):
        status, headers, body = await call(tls, server.port, "LOCK", "/s/lock")
        assert (status, body) == (200, b"locked")
        assert headers["lock-token"] == ["<opaquelocktoken:demo>"]
        assert (await call(tls, server.port, "UNLOCK", "/s/lock"))[0] == 204
        status, _, body = await call(tls, server.port, "PROPPATCH", "/s/lock")
        assert (status, body) == (207, b"<multistatus/>")

    serve(App(Streams, tokens={}), tls, main)


def test_the_new_methods_are_in_the_raw_method_list():
    from vector2.core.unit import RAW_METHODS

    for method in ("LOCK", "UNLOCK", "PROPPATCH"):
        assert method in RAW_METHODS
    with pytest.raises(ValueError, match="raw route uses one of"):
        raw("TRACE", "/x")
