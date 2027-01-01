"""A right or a login that ends while a socket is open: a GraphQL subscription and a
WebSocket. Needs the modules `roles`, `login` and `graphql` installed and
VECTOR2_TEST_ROLES and VECTOR2_TEST_GRAPHQL set; otherwise it is skipped."""

import asyncio
import json
import os
from collections.abc import AsyncIterator

import pytest

if not (os.environ.get("VECTOR2_TEST_ROLES") and os.environ.get("VECTOR2_TEST_GRAPHQL")):
    pytest.skip("VECTOR2_TEST_ROLES or VECTOR2_TEST_GRAPHQL is not set", allow_module_level=True)

from vector2 import App, Caller, Session, command, session, stream, unit  # noqa: E402
from vector2.roles import Access, AccessCan, Can, Role, StoredRoles  # noqa: E402
from conftest import TCP, file_app, make_tables  # noqa: E402
from test_module_graphql import Line, PROTOCOL  # noqa: E402
from test_security_roles import Migrate  # noqa: E402
from test_session import Socket  # noqa: E402
from vector2 import _loop  # noqa: E402

PASSWORD = "correct horse battery"


class FeedCan(Can):
    READ = "feed:read"


class Admin(Role):
    can = AccessCan.MANAGE, FeedCan.READ


async def ticking() -> AsyncIterator[int]:
    for number in range(600):
        yield number
        await asyncio.sleep(0.1)


@unit
class Feed:
    @stream(allow=FeedCan.READ)
    async def numbers(self) -> AsyncIterator[int]:
        async for number in ticking():
            yield number

    @session(allow=FeedCan.READ)
    async def room(self, session: Session[str, str]) -> None:
        async for line in session:
            await session.send(line)


@unit
class Team:
    access: Access

    @command(path="/first", public=True)
    async def first(self) -> None:
        await self.access.first_admin("acme", "ann", Admin)

    @command(path="/give/{user}", allow=AccessCan.MANAGE)
    async def give(self, user: str) -> None:
        await self.access.give(user, "reader")

    @command(path="/reader", allow=AccessCan.MANAGE)
    async def reader(self) -> None:
        await self.access.add_role("reader", ["feed:read"])

    @command(path="/take/{user}", allow=AccessCan.MANAGE)
    async def take(self, user: str) -> None:
        await self.access.take(user, "reader")


async def subscribed(client, token):
    """A GraphQL socket with a running subscription, and a WebSocket, both of `token`."""
    sent = {"Sec-WebSocket-Protocol": f"{PROTOCOL}, bearer.{token}"}
    sock = await asyncio.to_thread(Socket, client.port, "/graphql/ws", sent)
    graphql = Line(sock)
    graphql.say(type="connection_init")
    assert await graphql.hear() == {"type": "connection_ack"}
    graphql.start("1", "subscription { feedNumbers }")
    said = await graphql.hear()
    assert said["type"] == "next", said
    room = await asyncio.to_thread(Socket, client.port, "/feed/room", client.bearer(token))
    assert room.status == 101, room.head
    return graphql, room


async def last_word(graphql):
    """The first message that is no item, within 15 seconds."""
    async with asyncio.timeout(15):
        while (said := await graphql.hear())["type"] == "next":
            pass
    return said


async def test_a_role_taken_away_ends_what_runs(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    tokens = {"ann": Caller("acme", "ann"), "bob": Caller("acme", "bob")}
    config = (f'{TCP}[modules]\nuse = ["db", "sqlite", "roles", "graphql"]\n'
              f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/live.db"\n')
    app = App(Feed, Team, provide=[Access(roles=[Admin], stored=StoredRoles(refresh=1))], tokens=tokens, config=config)
    await _loop._command(app, Migrate(), str(tmp_path), "dev")
    async with serving(app) as (client, _):
        async def post(who, path):
            return (await client.call("POST", f"/team/{path}", None, client.bearer(who))).status

        assert [await post("ann", "first"), await post("ann", "reader"), await post("ann", "give/bob")] == [200] * 3
        await asyncio.sleep(0.2)
        graphql, room = await subscribed(client, "bob")
        assert await post("ann", "take/bob") == 200
        said = await last_word(graphql)
        assert (said["type"], said["payload"][0]["extensions"]["code"]) == ("error", "E_FORBIDDEN"), said
        assert (await asyncio.to_thread(room.closed))[0] == 4403
        graphql.sock.close()


async def test_a_logout_ends_what_runs(serving, tmp_path):
    config = (f'{TCP}[modules]\nuse = ["db", "sqlite", "login", "roles", "graphql"]\n'
              f'[db]\nkind = "sqlite"\nname = "{(tmp_path / "login.db").as_posix()}"\n'
              '[login]\nsign_up = true\ntenant = "acme"\npermissions = ["feed:read"]\n')
    app = file_app(tmp_path, config, Feed, provide=[Access(roles=[Admin])])
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/auth/sign-up", {"username": "ann", "password": PASSWORD})
        assert reply.status == 200, reply.text
        token = reply.json["access_token"]
        graphql, room = await subscribed(client, token)
        assert (await client.call("POST", "/auth/logout-all", None, client.bearer(token))).status in (200, 204)
        async with asyncio.timeout(20):
            while True:
                opcode, payload = await asyncio.to_thread(graphql.sock.receive)
                if opcode == 8:
                    break
        assert int.from_bytes(payload[:2], "big") == 4401
        assert (await asyncio.to_thread(room.closed))[0] == 4401
        graphql.sock.close()
