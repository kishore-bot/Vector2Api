"""Sessions that a module serves. Needs the fixture `echo` installed and
VECTOR2_TEST_SESSION set; otherwise it is skipped."""

import asyncio
import os

import pytest

if not os.environ.get("VECTOR2_TEST_SESSION"):
    pytest.skip("VECTOR2_TEST_SESSION is not set", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402
from test_session import BINARY, TEXT, Socket  # noqa: E402

CONFIG = "[server]\nhttp_tcp = true\n[limits]\ndrain = 2\n[modules]\nuse = [\"echo\"]\n"
TOKENS = {
    "ann": Caller(tenant="shop", user_id="ann", permissions=["echo.use"]),
    "bob": Caller(tenant="shop", user_id="bob", permissions=[]),
}


@unit
class Nothing:
    @query(public=True)
    async def ping(self) -> str:
        return "pong"


def app(config=CONFIG):
    return App(Nothing, tokens=TOKENS, config=config)


async def opened(client, path, headers=None):
    return await asyncio.to_thread(Socket, client.port, path, headers or {})


def bearer(name):
    return {"Authorization": f"Bearer {name}"}


async def test_messages_come_back_as_they_were_sent(serving):
    async with serving(app()) as (client, _):
        sock = await opened(client, "/echo/blue", {"x-greeting": "hi"})
        assert await asyncio.to_thread(sock.receive) == (TEXT, b"blue   hi")
        for kind, body in ((TEXT, b"a"), (BINARY, b"\x00\xff")):
            sock.send(body, kind)
            assert await asyncio.to_thread(sock.receive) == (kind, body)
        sock.close()


@pytest.mark.parametrize(("text", "code"), [("close", 4000), ("return", 4001), ("refuse", 4403)])
async def test_close_codes(serving, text, code):
    async with serving(app()) as (client, _):
        sock = await opened(client, "/echo/a")
        await asyncio.to_thread(sock.receive)
        sock.send(text)
        assert (await asyncio.to_thread(sock.closed))[0] == code
        sock.close()


async def test_who_may_open_and_which_protocol(serving):
    async with serving(app()) as (client, _):
        offered = {"Sec-WebSocket-Protocol": "other, echo.v1"}
        for headers, status in (
            (offered, 401),
            ({**bearer("bob"), **offered}, 403),
            (bearer("ann"), 400),
            ({**bearer("ann"), "Sec-WebSocket-Protocol": "other"}, 400),
        ):
            sock = await opened(client, "/echo-named", headers)
            assert sock.status == status, headers
            sock.close()
        sock = await opened(client, "/echo-named", {**bearer("ann"), **offered})
        assert await asyncio.to_thread(sock.receive) == (TEXT, b" echo.v1 ann ")
        sock.close()


async def test_a_stop_closes_with_1001(serving):
    async with serving(app()) as (client, server):
        sock = await opened(client, "/echo/a")
        await asyncio.to_thread(sock.receive)
        server.stop()
        assert (await asyncio.to_thread(sock.closed))[0] == 1001
        sock.close()

