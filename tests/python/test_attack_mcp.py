"""A tool that the caller may not use is neither listed nor callable, also in a batch or
under a name that looks like it, and a page of another website is refused. Needs the
module `mcp`."""

import pytest

pytest.importorskip("vector2.mcp")

from vector2 import App, Caller, command, query, unit  # noqa: E402

TCP = "[server]\nhttp_tcp = true\n"
TOKENS = {
    "ann": Caller("acme", "ann", ("use",)),
    "bob": Caller("acme", "bob", ("use",)),
    "eve": Caller("globex", "eve", ("use",)),
    "lite": Caller("acme", "lite", ()),
}
RUNS: list[str] = []
CONFIG = TCP + '[modules]\nuse = ["mcp"]\n[mcp]\ntools = ["Door.who"]\nwrites = ["Door.secret"]\n'
ACCEPT = {"accept": "application/json, text/event-stream", "mcp-protocol-version": "2025-11-25"}


@unit(path="/door")
class Door:
    @query(allow="use")
    def who(self, caller: Caller) -> str:
        return caller.user_id

    @command(allow="admin")
    def secret(self) -> str:
        RUNS.append("secret")
        return "the secret"


def call(name: str) -> dict:
    return {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": {}}}


def app():
    return App(Door, tokens=TOKENS, config=CONFIG)


async def test_a_tool_without_the_right_is_not_listed(serving):
    async with serving(app()) as (client, _):
        listed = {"jsonrpc": "2.0", "id": 1, "method": "tools/list"}
        reply = await client.call("POST", "/mcp", listed, {**client.bearer("lite"), **ACCEPT})
        assert b"Door.secret" not in reply.body, ("listed without right", reply.body[:300])
        reply = await client.call("POST", "/mcp", listed, {**client.bearer("ann"), **ACCEPT})
        assert b"Door.who" in reply.body


async def test_a_tool_without_the_right_is_not_callable_by_any_name(serving):
    async with serving(app()) as (client, _):
        RUNS.clear()
        bearer = {**client.bearer("lite"), **ACCEPT}
        for name in ["Door.secret", "door.secret", "Door.secret ", "Door.SECRET", "Door.secret/../who"]:
            reply = await client.call("POST", "/mcp", call(name), bearer)
            assert b"the secret" not in reply.body, ("called", name, reply.body[:200])
        assert RUNS == []


async def test_a_batch_cannot_carry_a_tool_without_the_right(serving):
    async with serving(app()) as (client, _):
        RUNS.clear()
        batch = [call("Door.who"), call("Door.secret")]
        reply = await client.call("POST", "/mcp", batch, {**client.bearer("lite"), **ACCEPT})
        assert b"the secret" not in reply.body and RUNS == [], ("batch ran it", reply.body[:300])


async def test_a_foreign_origin_is_refused(serving):
    async with serving(app()) as (client, _):
        bearer = {**client.bearer("ann"), **ACCEPT}
        reply = await client.call("POST", "/mcp", call("Door.who"), {**bearer, "origin": "https://evil.test"})
        assert reply.status == 403, ("foreign origin accepted", reply.status, reply.body[:200])


async def test_a_rebinding_page_is_refused(serving):
    # A page of evil.test, once its name points at 127.0.0.1, sends its own Origin.
    # A lone foreign Host with a bearer token is not refused: a proxy may send it.
    async with serving(app()) as (client, _):
        bearer = {**client.bearer("ann"), **ACCEPT}
        for host in ("evil.test", "evil.test:" + str(client.port)):
            origin = f"http://{host}"
            reply = await client.call("POST", "/mcp", call("Door.who"), {**bearer, "host": host, "origin": origin})
            assert reply.status == 403, ("rebinding page accepted", host, reply.status, reply.body[:200])
