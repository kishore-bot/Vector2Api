"""End-to-end WebSocket tests with an independent client."""

import asyncio
import json
import ssl
from contextlib import AsyncExitStack
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, command, stream, unit
from vector2.core.unit import ClientAddress


ORIGIN = "https://client.test"
WRITE = "echo:write"


@dataclass
class Echo:
    count: int


@pytest.fixture
def websocket(tls):
    client = pytest.importorskip("websockets.asyncio.client")
    errors = pytest.importorskip("websockets.exceptions")
    context = ssl.create_default_context(cafile=tls.cert)

    def connect(port, path, *, token=None, origin=ORIGIN, method=None, forwarded=None):
        headers = {} if forwarded is None else {"X-Forwarded-For": forwarded}
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        if method is not None:
            headers["Vector-Method"] = method
        return client.connect(
            f"wss://localhost:{port}{path}",
            host="127.0.0.1",
            ssl=context,
            additional_headers=headers,
            origin=origin,
            proxy=None,
            open_timeout=5,
            close_timeout=3,
        )

    return connect, errors.InvalidStatus


def websocket_app(handler, tokens):
    return App(handler, tokens=tokens, config={"server": {"websocket_origins": [ORIGIN]}})


async def record(wire):
    message = await wire.recv()
    assert isinstance(message, bytes)
    assert len(message) >= 2
    return int.from_bytes(message[:2], "big"), message[2:]


async def test_websocket_admits_before_upgrade_and_dispatches_typed_command(tls, websocket):
    connect, invalid_status = websocket
    dispatched = []

    @unit
    class Socket:
        @command(allow=WRITE)
        def echo(self, request: Echo, caller: Caller) -> list[str | int]:
            dispatched.append(caller.tenant)
            return [caller.tenant, request.count]

    app = websocket_app(
        Socket,
        {"writer": Caller("blue", permissions=(WRITE,)), "reader": Caller("green")},
    )
    async with app.serve(**tls.files) as server, asyncio.timeout(20):
        for token, origin, status in [
            (None, ORIGIN, 401),
            ("reader", ORIGIN, 403),
            ("writer", "https://unlisted.test", 403),
        ]:
            with pytest.raises(invalid_status) as denied:
                await connect(server.port, "/socket/echo", token=token, origin=origin, method="POST")
            assert denied.value.response.status_code == status
        assert dispatched == []

        async with connect(server.port, "/socket/echo", token="writer", method="POST") as wire:
            assert wire.response.status_code == 101
            await wire.send(b'{"count":"wrong type"}')
            status, body = await record(wire)
            assert (status, json.loads(body)["error"]["code"]) == (400, "E_VALIDATION")
            assert dispatched == []
            await wire.send(b'{"count":7}')
            status, body = await record(wire)
            assert (status, json.loads(body)) == (200, ["blue", 7])
            await wire.send('{"count":8}')
            status, body = await record(wire)
            assert (status, json.loads(body)) == (200, ["blue", 8])
        assert dispatched == ["blue", "blue"]


@pytest.mark.parametrize("trusted, seen", [(["127.0.0.0/8"], "203.0.113.9"), ([], "127.0.0.1")])
async def test_websocket_behind_a_proxy_knows_the_client(tls, websocket, trusted, seen):
    connect, _ = websocket

    @unit
    class Socket:
        @command(allow=WRITE)
        def where(self, request: Echo, client: ClientAddress) -> str:
            return client.ip

    app = App(Socket, tokens={"writer": Caller("blue", permissions=(WRITE,))},
              config={"server": {"websocket_origins": [ORIGIN]}, "proxy": {"trusted": trusted}})
    async with app.serve(**tls.files) as server, asyncio.timeout(20):
        async with connect(server.port, "/socket/where", token="writer", method="POST",
                           forwarded="192.0.2.7, 203.0.113.9") as wire:
            await wire.send(b'{"count":1}')
            status, body = await record(wire)
            assert (status, json.loads(body)) == (200, seen)


async def test_websocket_delivers_10000_stream_items_and_cancels_on_disconnect(tls, websocket):
    connect, _ = websocket
    closed = asyncio.Event()
    continue_slow = asyncio.Event()
    produced = 0
    slow_target = 1_000
    large_item = "x" * (32 * 1024)

    @unit
    class Socket:
        @stream
        async def items(self, waiting: bool = False) -> AsyncIterator[int | str]:
            nonlocal produced
            if waiting:
                try:
                    yield 0
                    await continue_slow.wait()
                    for _ in range(slow_target):
                        produced += 1
                        yield large_item
                finally:
                    closed.set()
            else:
                for number in range(10_000):
                    yield number

    app = websocket_app(Socket, {"blue": Caller("blue"), "green": Caller("green")})
    async with app.serve(**tls.files) as server, asyncio.timeout(30):
        async with connect(server.port, "/socket/items?waiting=true", token="blue") as slow:
            await slow.send(b"")
            status, body = await record(slow)
            assert (status, json.loads(body)) == (200, 0)
            continue_slow.set()
            async with connect(server.port, "/socket/items", token="green") as fast:
                await fast.send(b"")
                received = []
                while True:
                    status, body = await record(fast)
                    if status == 0:
                        assert body == b""
                        break
                    assert status == 200
                    received.extend(json.loads(line) for line in body.splitlines())
                assert received == list(range(10_000))
            assert 0 < produced < slow_target
            assert not closed.is_set()
        await asyncio.wait_for(closed.wait(), 5)


async def test_websocket_session_caps_preserve_the_other_tenants_access(tls, websocket):
    connect, invalid_status = websocket

    @unit
    class Socket:
        @stream
        async def items(self, caller: Caller) -> AsyncIterator[str]:
            yield caller.tenant

    tokens = {f"blue-{index}": Caller("blue", user_id=str(index)) for index in range(5)}
    tokens["green"] = Caller("green")
    app = websocket_app(Socket, tokens)
    async with app.serve(**tls.files) as server, asyncio.timeout(20):
        def open_socket(token):
            return connect(server.port, "/socket/items", token=token, origin=None)

        async with AsyncExitStack() as opened:
            for _ in range(4):
                await opened.enter_async_context(open_socket("blue-0"))
            with pytest.raises(invalid_status) as denied:
                await open_socket("blue-0")
            assert denied.value.response.status_code == 429

            for index in range(1, 4):
                for _ in range(4):
                    await opened.enter_async_context(open_socket(f"blue-{index}"))
            with pytest.raises(invalid_status) as denied:
                await open_socket("blue-4")
            assert denied.value.response.status_code == 429

            async with open_socket("green") as wire:
                await wire.send(b"")
                status, body = await record(wire)
                assert (status, json.loads(body)) == (200, "green")
                assert await record(wire) == (0, b"")
