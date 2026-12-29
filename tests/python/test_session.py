"""`@session` over a real WebSocket: the typed loop, a wrong message, close codes,
a follow and the stop of the app. The client is the standard library only."""

import asyncio
import base64
import contextlib
import json
import os
import socket
import ssl
import struct
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Flow, Forbidden, Send, Session, SessionClosed, command, event, session, unit
from vector2.errors import StartupError

CONFIG = "[server]\nhttp_tcp = true\n[limits]\ndrain = 2\n"
TOKENS = {"ann": Caller(tenant="shop", user_id="ann", permissions=[])}

TEXT, BINARY, CLOSE, PING, PONG = 1, 2, 8, 9, 10


class Socket:
    """A blocking WebSocket client. Tests use it through `asyncio.to_thread`."""

    def __init__(self, port, path, headers=None):
        context = ssl.create_default_context()
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        raw = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.wire = context.wrap_socket(raw)
        key = base64.b64encode(os.urandom(16)).decode()
        lines = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{port}", "Connection: Upgrade",
                 "Upgrade: websocket", "Sec-WebSocket-Version: 13", f"Sec-WebSocket-Key: {key}"]
        lines += [f"{name}: {value}" for name, value in (headers or {}).items()]
        self.wire.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            byte = self.wire.recv(1)
            assert byte, head
            head += byte
        self.status = int(head.split()[1])
        self.head = head.decode()

    def _read(self, size):
        data = b""
        while len(data) < size:
            part = self.wire.recv(size - len(data))
            assert part, "the connection ended"
            data += part
        return data

    def send(self, payload, kind=TEXT):
        data = payload.encode() if isinstance(payload, str) else payload
        mask = os.urandom(4)
        size = len(data)
        head = bytes([0x80 | kind])
        head += bytes([0x80 | size]) if size < 126 else bytes([0x80 | 126]) + struct.pack(">H", size)
        self.wire.sendall(head + mask + bytes(byte ^ mask[at % 4] for at, byte in enumerate(data)))

    def receive(self):
        """`(kind, payload)` of the next frame that is not a ping."""
        while True:
            first, second = self._read(2)
            size = second & 0x7F
            if size == 126:
                size = struct.unpack(">H", self._read(2))[0]
            elif size == 127:
                size = struct.unpack(">Q", self._read(8))[0]
            payload = self._read(size)
            if first & 0x0F == PING:
                self.send(payload, PONG)
                continue
            return first & 0x0F, payload

    def message(self):
        kind, payload = self.receive()
        assert kind == TEXT, (kind, payload)
        return json.loads(payload)

    def closed(self):
        """The close code and reason."""
        kind, payload = self.receive()
        assert kind == CLOSE, (kind, payload)
        return struct.unpack(">H", payload[:2])[0], payload[2:].decode()

    def close(self):
        self.wire.close()


@dataclass
class Line:
    text: str
    times: int = 1


@dataclass
class Echo:
    room: str
    text: str


@event(keep=0)
@dataclass
class News:
    title: str


left = []


@unit
class Chat:
    news: Send[News]
    heard: Flow[News]

    @session
    async def room(self, session: Session[Line, Echo], room: str) -> None:
        async for line in session:
            if line.text == "close":
                session.close(4000)
            elif line.text == "refuse":
                raise Forbidden("no")
            elif line.text == "crash":
                raise ValueError("secret detail")
            elif line.text == "return":
                return
            else:
                for _ in range(line.times):
                    await session.send(Echo(room, line.text))
        left.append(room)
        with pytest.raises(SessionClosed):
            await session.send(Echo(room, "late"))

    @session
    async def watch(self, session: Session[Line, News]) -> None:
        session.follow(self.heard)
        await session.send(News("ready"))
        async for _ in session:
            pass

    @session
    async def me(self, session: Session[Line, Echo], caller: Caller) -> None:
        await session.send(Echo(caller.tenant, caller.user_id))

    @command
    async def publish(self, title: str) -> str:
        await self.news(News(title))
        return title


def app(config=CONFIG):
    return App(Chat, tokens=TOKENS, config=config)


def bearer():
    return {"Authorization": "Bearer ann"}


@contextlib.asynccontextmanager
async def open_socket(client, path, headers=None):
    made = await asyncio.to_thread(Socket, client.port, path, bearer() if headers is None else headers)
    try:
        yield made
    finally:
        made.close()


async def test_typed_messages_come_and_go(serving):
    async with serving(app()) as (client, _):
        async with open_socket(client, "/chat/room?room=a") as sock:
            assert sock.status == 101
            sock.send(json.dumps({"text": "hi", "times": 3}))
            for _ in range(3):
                assert await asyncio.to_thread(sock.message) == {"room": "a", "text": "hi"}


async def test_a_wrong_message_names_the_field(serving):
    async with serving(app()) as (client, _):
        async with open_socket(client, "/chat/room?room=a") as sock:
            sock.send(json.dumps({"text": 1}))
            code, reason = await asyncio.to_thread(sock.closed)
            assert code == 1007 and reason.startswith("text: ")


@pytest.mark.parametrize(("text", "code"), [("return", 1000), ("close", 4000), ("refuse", 4403), ("crash", 1011)])
async def test_close_codes(serving, text, code):
    async with serving(app()) as (client, _):
        async with open_socket(client, "/chat/room?room=a") as sock:
            sock.send(json.dumps({"text": text}))
            assert await asyncio.to_thread(sock.closed) == (code, "")


async def test_who_may_open(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/chat/room?room=a", headers=bearer())).status == 426
        assert (await client.call("GET", "/chat/room?room=a")).status == 401
        for headers, status in (({}, 401), ({**bearer(), "Origin": "https://evil.example"}, 403)):
            async with open_socket(client, "/chat/room?room=a", headers) as sock:
                assert sock.status == status


async def test_a_page_gives_its_token_as_a_protocol_and_the_method_gets_the_caller(serving):
    async with serving(app()) as (client, _):
        offer = {"Sec-WebSocket-Protocol": "vector2, bearer.ann"}
        async with open_socket(client, "/chat/me", offer) as sock:
            assert sock.status == 101
            assert "sec-websocket-protocol: vector2\r\n" in sock.head.lower()
            assert "bearer" not in sock.head.lower()
            assert await asyncio.to_thread(sock.message) == {"room": "shop", "text": "ann"}
        for offer, status in (("vector2, bearer.nobody", 401), ("vector2", 401), ("bearer.ann", 400)):
            async with open_socket(client, "/chat/me", {"Sec-WebSocket-Protocol": offer}) as sock:
                assert sock.status == status, offer


async def test_a_client_that_leaves_ends_the_loop(serving):
    left.clear()
    async with serving(app()) as (client, _):
        async with open_socket(client, "/chat/room?room=gone"):
            pass
        async with asyncio.timeout(5):
            while left != ["gone"]:
                await asyncio.sleep(0.01)


async def test_a_flow_goes_to_the_client(serving):
    async with serving(app()) as (client, _):
        async with open_socket(client, "/chat/watch") as sock:
            assert await asyncio.to_thread(sock.message) == {"title": "ready"}
            reply = await client.call("POST", "/chat/publish?title=one", headers=client.bearer("ann"))
            assert reply.status == 200, reply.body
            assert await asyncio.to_thread(sock.message) == {"title": "one"}


async def test_a_stop_closes_with_1001(serving):
    left.clear()
    async with serving(app()) as (client, server):
        async with open_socket(client, "/chat/room?room=stop") as sock:
            server.stop()
            assert (await asyncio.to_thread(sock.closed))[0] == 1001
            # As `run` does: the end of the block stops again, which cuts off what still runs.
            await server.finished()
    assert left == ["stop"]


@pytest.mark.parametrize("handler", ["no_session", "body", "returns"])
def test_wrong_declarations_stop_the_start(handler):
    async def no_session(self) -> None: ...
    async def body(self, session: Session[Line, Echo], line: Line) -> None: ...
    async def returns(self, session: Session[Line, Echo]) -> int: ...

    function = {"no_session": no_session, "body": body, "returns": returns}[handler]
    broken = unit(type("Broken", (), {"live": session(public=True)(function)}))
    with pytest.raises(StartupError):
        App(broken, config=CONFIG)
