"""Callers: a bearer token names the caller, `allow` asks for a permission,
`public` needs no caller, a wrong or missing token gives 401, a missing
permission gives 403, and `Rate` limits each caller."""

import pytest

from vector2 import App, Caller, ClientAddress, Rate, StartupError, provider, query, unit
from conftest import TCP

READER = Caller("acme", "u1", ("orders.read",))
OTHER = Caller("globex", "u2", ())


@unit
class Secure:
    @query
    def me(self, caller: Caller) -> str:
        return f"{caller.tenant}/{caller.user_id}"

    @query(allow="orders.read")
    def read(self, caller: Caller) -> str:
        return caller.user_id

    @query(public=True)
    def open(self) -> str:
        return "anyone"

    @query(public=True)
    def where(self, client: ClientAddress) -> str:
        return str(client.ip)

    @query(rate=Rate(2, per="minute"))
    def limited(self, caller: Caller) -> str:
        return caller.user_id


TOKENS = {"reader": READER, "other": OTHER}


async def test_token_names_the_caller(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/secure/me", None, client.bearer("reader"))
    assert reply.status == 200
    assert reply.json == "acme/u1"


async def test_missing_token_gives_401(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/secure/me")
    assert reply.status == 401
    assert reply.error == "E_UNAUTHORIZED"


async def test_unknown_token_gives_401(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/secure/me", None, client.bearer("forged"))
    assert reply.status == 401
    assert reply.error == "E_UNAUTHORIZED"
    assert "forged" not in reply.text


async def test_permission_missing_gives_403(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        denied = await client.call("GET", "/secure/read", None, client.bearer("other"))
        allowed = await client.call("GET", "/secure/read", None, client.bearer("reader"))
    assert denied.status == 403
    assert denied.error == "E_FORBIDDEN"
    assert allowed.status == 200
    assert allowed.json == "u1"


async def test_public_route_needs_no_caller(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/secure/open")
    assert reply.status == 200
    assert reply.json == "anyone"


async def test_public_app_without_tokens_serves_public_routes(serving):
    @unit
    class Open:
        @query(public=True)
        def ping(self) -> str:
            return "pong"

    app = App(Open, config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/open/ping")).json == "pong"


async def test_client_address_is_the_peer_ip(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/secure/where")
    assert reply.json == "127.0.0.1"


async def test_rate_limits_each_caller_on_its_own(serving):
    app = App(Secure, tokens=TOKENS, config=TCP)
    async with serving(app) as (client, _):
        first = await client.call("GET", "/secure/limited", None, client.bearer("reader"))
        second = await client.call("GET", "/secure/limited", None, client.bearer("reader"))
        third = await client.call("GET", "/secure/limited", None, client.bearer("reader"))
        other = await client.call("GET", "/secure/limited", None, client.bearer("other"))
    assert [first.status, second.status] == [200, 200]
    assert third.status == 429
    assert third.error == "E_RATE_LIMIT"
    assert other.status == 200
    assert other.json == "u2"


def test_caller_needs_a_tenant():
    with pytest.raises(ValueError, match="tenant"):
        Caller("   ")


def test_caller_rejects_a_permission_with_a_space():
    with pytest.raises(ValueError, match="permission"):
        Caller("acme", "u1", ("orders read",))


def test_caller_can_and_permissions():
    caller = Caller("acme", "u1", ("orders.read", "orders.write"))
    assert caller.can("orders.write")
    assert not caller.can("admin")
    assert caller.permissions == ("orders.read", "orders.write")
    assert caller == Caller("acme", "u1", ("orders.read", "orders.write"))
    assert caller != Caller("globex", "u1", ("orders.read", "orders.write"))


def test_caller_is_read_only():
    caller = Caller("acme", "u1")
    with pytest.raises(AttributeError):
        caller.tenant = "other"  # type: ignore[misc]


def test_a_provider_cannot_make_a_caller():
    @provider
    def fake() -> Caller:
        return Caller("acme", "u1")

    @unit
    class Needs:
        @query(public=True)
        def ping(self, caller: Caller) -> str:
            return "pong"

    with pytest.raises(StartupError, match="cannot provide a Caller"):
        App(Needs, provide=[fake], config=TCP)
