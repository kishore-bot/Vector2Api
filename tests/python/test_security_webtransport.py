"""WebTransport on an app: who may open a session, a role taken away while it is open, and a
client that takes nothing or closes while the server sends. Needs the module `roles`,
VECTOR2_TEST_ROLES, and VECTOR_TEST_AIOQUIC: a Python with aioquic; otherwise skipped."""

import asyncio
import os
import re
import sys

import pytest

AIOQUIC = os.environ.get("VECTOR_TEST_AIOQUIC")
if not (AIOQUIC and os.environ.get("VECTOR2_TEST_ROLES")):
    pytest.skip("VECTOR_TEST_AIOQUIC or VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import App, Caller, Session, _loop, command, session, unit  # noqa: E402
from vector2.roles import Access, AccessCan, Can, Role, StoredRoles  # noqa: E402
from conftest import TCP  # noqa: E402
from test_security_roles import Migrate  # noqa: E402


class RoomCan(Can):
    READ = "room:read"


class Admin(Role):
    can = AccessCan.MANAGE, RoomCan.READ


@unit
class Talk:
    access: Access

    @session(allow=RoomCan.READ)
    async def room(self, session: Session[str, str]) -> None:
        async for line in session:
            await session.send(line)

    @session(allow=RoomCan.READ)
    async def pour(self, session: Session[str, str]) -> None:
        while True:
            await session.send("x" * 60000)

    @command(path="/first", public=True)
    async def first(self) -> None:
        await self.access.first_admin("acme", "ann", Admin)

    @command(path="/reader", allow=AccessCan.MANAGE)
    async def reader(self) -> None:
        await self.access.add_role("reader", ["room:read"])

    @command(path="/give", allow=AccessCan.MANAGE)
    async def give(self) -> None:
        await self.access.give("bob", "reader")

    @command(path="/take", allow=AccessCan.MANAGE)
    async def take(self) -> None:
        await self.access.take("bob", "reader")


CLIENT = '''
import asyncio, json, ssl, struct, sys
from aioquic.asyncio import QuicConnectionProtocol, connect
from aioquic.h3.connection import H3_ALPN, H3Connection
from aioquic.h3.events import DataReceived, HeadersReceived, WebTransportStreamDataReceived
from aioquic.quic.configuration import QuicConfiguration

PORT = int(sys.argv[1])

class Client(QuicConnectionProtocol):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.http = H3Connection(self._quic, enable_webtransport=True)
        self.status, self.data, self.capsules = None, bytearray(), bytearray()
        self.arrived = asyncio.Event()

    def quic_event_received(self, event):
        for item in self.http.handle_event(event):
            if isinstance(item, HeadersReceived):
                self.status = int(dict(item.headers)[b":status"])
            elif isinstance(item, WebTransportStreamDataReceived):
                self.data.extend(item.data)
            elif isinstance(item, DataReceived):
                self.capsules.extend(item.data)
        self.arrived.set()

    async def until(self, ready, seconds=30):
        async with asyncio.timeout(seconds):
            while not ready():
                self.arrived.clear()
                await self.arrived.wait()

    async def start(self, path, token):
        self.session = self._quic.get_next_available_stream_id()
        head = [(b":method", b"CONNECT"), (b":scheme", b"https"), (b":authority", f"127.0.0.1:{PORT}".encode()),
                (b":path", path.encode()), (b":protocol", b"webtransport")]
        if token:
            head.append((b"authorization", f"Bearer {token}".encode()))
        self.http.send_headers(self.session, head)
        self.transmit()
        await self.until(lambda: self.status is not None)
        return self.status

    def say(self, stream, text):
        body = json.dumps(text).encode()
        self._quic.send_stream_data(stream, struct.pack("!I", len(body)) + body)
        self.transmit()

    async def code(self, seconds=30):
        await self.until(lambda: len(self.capsules) >= 8, seconds)
        return struct.unpack("!I", self.capsules[4:8])[0]

def client():
    configuration = QuicConfiguration(alpn_protocols=H3_ALPN, is_client=True, max_datagram_frame_size=65536)
    configuration.verify_mode = ssl.CERT_NONE
    return connect("127.0.0.1", PORT, configuration=configuration, create_protocol=Client)

async def main(mode):
    if mode == "refused":
        for path, token, status in [("/talk/room", None, 401), ("/talk/room", "forged", 401),
                                    ("/talk/room", "bob", 403), ("/talk/nothing", "ann", 404)]:
            async with client() as c:
                assert await c.start(path, token) == status, (path, token, c.status)
    elif mode == "taken":
        async with client() as c:
            assert await c.start("/talk/room", "bob") == 200, c.status
            stream = c.http.create_webtransport_stream(c.session)
            c.say(stream, "here")
            await c.until(lambda: b"here" in c.data or c.capsules)
            assert not c.capsules, bytes(c.capsules)
            print("open", flush=True)
            assert await c.code() == 4403
    else:
        # Nothing is taken: the client never opens the stream the server writes to. One caller
        # gets its share of the places, and not one more.
        async def takes_nothing():
            async with client() as c:
                if await c.start("/talk/pour", "ann") == 200:
                    assert await c.code(20) in (1008, 1013), bytes(c.capsules)
                return c.status
        found = await asyncio.gather(*(takes_nothing() for _ in range(8)))
        assert set(found) == {200, 429} and found.count(200) >= 2, found
        # It leaves while the server sends, with and without the close of the session.
        for number in range(12):
            async with client() as c:
                assert await c.start("/talk/pour", "ann") == 200, (number, c.status)
                c.http.create_webtransport_stream(c.session)
                c.transmit()
                await c.until(lambda: len(c.data) > 100000)
                if number % 2:
                    c.http.send_data(c.session, b"\\x68\\x43\\x04\\x00\\x00\\x03\\xe8", end_stream=True)
                    c.transmit()
                    await asyncio.sleep(0.1)
        # Every seat of this caller is free again.
        async with client() as c:
            assert await c.start("/talk/room", "ann") == 200, c.status

asyncio.run(main(sys.argv[2]))
'''


async def run(port, mode, on_open=None):
    process = await asyncio.create_subprocess_exec(
        AIOQUIC, "-u", "-c", CLIENT, str(port), mode, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE
    )
    if on_open:
        assert (await asyncio.wait_for(process.stdout.readline(), 20)).strip() == b"open", await process.stderr.read()
        await on_open()
    _, errors = await asyncio.wait_for(process.communicate(), 200)
    assert process.returncode == 0, errors.decode()[-2000:]


async def test_who_may_open_a_session_and_keep_it(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    tokens = {"ann": Caller("acme", "ann"), "bob": Caller("acme", "bob")}
    config = (f'{TCP}[modules]\nuse = ["db", "sqlite", "roles"]\n'
              f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/wt.db"\n')
    app = App(Talk, provide=[Access(roles=[Admin], stored=StoredRoles(refresh=1))], tokens=tokens, config=config)
    await _loop._command(app, Migrate(), str(tmp_path), "dev")
    async with serving(app) as (client, _):
        async def post(path, token="ann"):
            reply = await client.call("POST", f"/talk/{path}", None, client.bearer(token))
            assert reply.status == 200, (path, reply.status)
            return reply

        reply = await post("first")
        port = int(re.search(r'h3=":(\d+)"', reply.headers["alt-svc"]).group(1))
        await post("reader")
        await asyncio.sleep(0.2)
        await run(port, "refused")
        await post("give")
        await asyncio.sleep(0.2)
        await run(port, "taken", on_open=lambda: post("take"))
        await run(port, "slow")
