"""TLS HTTP/1.1 and HTTP/2 through the same app routes."""

import asyncio
import json
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Flow, Limits, command, query, stream, unit


@dataclass
class Change:
    count: int


async def request(tls, port, path, protocol, *options, token=None):
    command_line = tls.curl(port, path, *options, "-w", "\n%{http_code} %{http_version}", token=token)
    command_line[command_line.index("--http3-only")] = protocol
    process = await asyncio.create_subprocess_exec(*command_line, stdout=asyncio.subprocess.PIPE)
    body, _ = await process.communicate()
    assert process.returncode == 0
    payload, _, result = body.rpartition(b"\n")
    status, version = result.split()
    return int(status), version.decode(), payload


@pytest.mark.parametrize(("protocol", "version"), [("--http1.1", "1.1"), ("--http2", "2")])
async def test_tcp_and_quic_use_the_same_admission_and_api(tls, protocol, version):
    invoked = []

    @unit(path="/")
    class Operations:
        @query(allow="stock:read", path="/read/{number}")
        def read(self, number: int, caller: Caller) -> str:
            invoked.append(caller.tenant)
            return f"{caller.tenant}:{number}"

        @command(allow="stock:write", path="/change")
        async def change(self, new: Change) -> int:
            return new.count

        @stream(public=True, path="/stream")
        async def numbers(self) -> Flow[int]:
            for i in range(20):
                yield i

    options = {"server": {"http_tcp": True}}
    tokens = {
        "fixture-read": Caller("first", "one", ("stock:read",)),
        "fixture-write": Caller("second", "two", ("stock:write",)),
    }
    app = App(Operations, tokens=tokens, config=options, limits=Limits(max_body_bytes=256))
    async with app.serve(**tls.files) as server:
        head = ("--include", "-H", "Accept: application/json")
        status, found, reply = await request(tls, server.port, "/read/8", protocol, *head, token="fixture-read")
        assert (status, found) == (200, version)
        headers, _, data = reply.partition(b"\r\n\r\n")
        assert f'alt-svc: h3=":{server.port}"'.encode() in headers.lower()
        assert json.loads(data) == "first:8"
        assert await request(tls, server.port, "/read/8", "--http3-only", token="fixture-read") == (200, "3", b'"first:8"')
        for token, expected in ((None, 401), ("fixture-write", 403)):
            status, found, reply = await request(tls, server.port, "/read/8", protocol, token=token)
            assert (status, found) == (expected, version)
            assert json.loads(reply)["error"]["code"] in {"E_UNAUTHORIZED", "E_FORBIDDEN"}
        assert invoked == ["first", "first"]
        status, found, reply = await request(
            tls, server.port, "/change", protocol, "-H", "Content-Type: application/json",
            "--data-binary", '{"count":2}', token="fixture-write",
        )
        assert (status, found, reply) == (200, version, b"2")
        status, _, reply = await request(
            tls, server.port, "/change", protocol, "-H", "Content-Type: application/json",
            "--data-binary", '{"count":"invalid"}', token="fixture-write",
        )
        assert status == 400 and json.loads(reply)["error"]["code"] == "E_VALIDATION"
        status, _, reply = await request(
            tls, server.port, "/change", protocol, "-H", "Content-Type: application/json",
            "--data-binary", '{"count":2,"padding":"' + "x" * 257 + '"}', token="fixture-write",
        )
        assert status == 413 and json.loads(reply)["error"]["code"] == "E_TOO_LARGE"
        status, _, reply = await request(
            tls, server.port, "/change", protocol, "--data-binary", '{"count":2}', token="fixture-write",
        )
        assert status == 415 and json.loads(reply)["error"]["code"] == "E_MEDIA_TYPE"
        status, _, reply = await request(tls, server.port, "/stream", protocol, "-H", "Accept: text/event-stream")
        assert status == 200 and reply == b"".join(f"data: {i}\n\n".encode() for i in range(20))


@pytest.mark.parametrize(("protocol", "version"), [("--http1.1", "1.1"), ("--http2", "2")])
async def test_tcp_deadline_releases_resources_and_other_requests(tls, protocol, version):
    stopped = asyncio.Event()

    @unit(path="/")
    class Operations:
        @query(public=True, path="/slow")
        async def slow(self) -> int:
            try:
                await asyncio.sleep(60)
            finally:
                stopped.set()
            return 1

        @query(public=True, path="/fast")
        def fast(self) -> int:
            return 2

    app = App(Operations, config={"server": {"http_tcp": True}}, limits=Limits(request_deadline=0.25))
    async with app.serve(**tls.files) as server:
        assert await request(tls, server.port, "/fast", protocol) == (200, version, b"2")
        status, found, payload = await request(tls, server.port, "/slow", protocol)
        assert (status, found, json.loads(payload)["error"]["code"]) == (504, version, "E_DEADLINE")
        await asyncio.wait_for(stopped.wait(), 3)
        assert await request(tls, server.port, "/fast", protocol) == (200, version, b"2")
        assert server.stats().served >= 3


async def test_tcp_listener_requires_tls(tls):
    @unit(path="/")
    class Operations:
        @query(public=True, path="/health")
        def health(self) -> bool:
            return True

    app = App(Operations, config={"server": {"http_tcp": True}})
    async with app.serve(**tls.files) as server:
        reader, writer = await asyncio.open_connection("127.0.0.1", server.port)
        try:
            writer.write(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            await writer.drain()
            answer = await asyncio.wait_for(reader.read(128), 3)
            assert not answer.startswith(b"HTTP/")
        finally:
            writer.close()
            await writer.wait_closed()
        assert await request(tls, server.port, "/health", "--http2") == (200, "2", b"true")


async def test_tcp_tenant_and_caller_limits_leave_room_for_other_tenants(tls):
    first = asyncio.Event()
    second = asyncio.Event()
    release = asyncio.Event()

    @unit(path="/")
    class Operations:
        @query(path="/hold/{number}")
        async def hold(self, number: int) -> int:
            (first if number == 1 else second).set()
            await release.wait()
            return number

        @query(path="/health")
        def health(self) -> bool:
            return True

    app = App(Operations, config={"server": {"http_tcp": True}}, limits=Limits(max_inflight=8), tokens={
        "alpha-one": Caller("alpha", "one"),
        "alpha-two": Caller("alpha", "two"),
        "alpha-three": Caller("alpha", "three"),
        "beta-one": Caller("beta", "one"),
    })
    async with app.serve(**tls.files) as server, asyncio.TaskGroup() as tasks:
        tasks.create_task(request(tls, server.port, "/hold/1", "--http2", token="alpha-one"))
        try:
            await asyncio.wait_for(first.wait(), 3)
            assert (await request(tls, server.port, "/health", "--http2", token="alpha-one"))[0] == 429
            tasks.create_task(request(tls, server.port, "/hold/2", "--http2", token="alpha-two"))
            await asyncio.wait_for(second.wait(), 3)
            assert (await request(tls, server.port, "/health", "--http2", token="alpha-three"))[0] == 429
            assert await request(tls, server.port, "/health", "--http2", token="beta-one") == (200, "2", b"true")
        finally:
            release.set()
