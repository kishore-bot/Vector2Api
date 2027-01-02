"""GraphQL made from the routes of an app: a field passes the checks of its route.
Needs the module `graphql` installed and VECTOR2_TEST_GRAPHQL set; otherwise it is
skipped."""

import asyncio
import contextlib
import json
import os
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

if not os.environ.get("VECTOR2_TEST_GRAPHQL"):
    pytest.skip("VECTOR2_TEST_GRAPHQL is not set", allow_module_level=True)

from vector2 import (  # noqa: E402
    App, Call, Caller, CookieSession, Html, Rate, Session, command, guard, query, session, stream, unit,
)
from conftest import TCP  # noqa: E402
from test_session import BINARY, Socket  # noqa: E402

CONFIG = TCP + '[modules]\nuse = ["graphql"]\n'
TOKENS = {"reader": Caller("acme", "u1", ("orders.read",)), "other": Caller("globex", "u2", ())}
RUNS: list[str] = []


@unit
class Secure:
    @query(allow="orders.read")
    def read(self, caller: Caller) -> str:
        return caller.tenant

    @query
    def mine(self, caller: Caller) -> str:
        return caller.tenant

    @query(rate=Rate(2, per="minute"))
    def limited(self, caller: Caller, n: int = 0) -> int:
        return n

    @command(public=True)
    def buy(self) -> int:
        RUNS.append("buy")
        return 1


@guard
class OnlyU1:
    def allow(self, call: Call) -> bool:
        return call.caller is not None and call.caller.user_id == "u1"


@unit(guards=(OnlyU1,))
class Vault:
    @query
    def gold(self) -> str:
        return "gold"


@unit
class Chat:
    @session(public=True)
    async def room(self, session: Session[str, str]) -> None:
        async for line in session:
            await session.send(line)


PRODUCED = {"count": 0}
ENDED: list[str] = []


@dataclass
class Moved:
    id: int
    status: str


@unit
class Feed:
    @stream(public=True)
    async def moved(self, id: int) -> AsyncIterator[Moved]:
        for status in ("packed", "shipped"):
            yield Moved(id, status)

    @stream(allow="orders.read")
    async def orders(self, caller: Caller, count: int = 2) -> AsyncIterator[str]:
        for n in range(count):
            yield f"{caller.tenant}:{n}"

    @stream
    async def mine(self, caller: Caller) -> AsyncIterator[str]:
        yield caller.tenant

    @stream(public=True)
    async def endless(self, name: str = "a") -> AsyncIterator[str]:
        try:
            while True:
                PRODUCED["count"] += 1
                yield "x" * 60000
        finally:
            ENDED.append(name)

    @stream(public=True)
    async def silent(self, name: str = "a") -> AsyncIterator[str]:
        try:
            await asyncio.sleep(3600)
            yield "late"
        finally:
            ENDED.append(name)

    @stream(public=True)
    async def breaks(self) -> AsyncIterator[str]:
        yield "one"
        await asyncio.sleep(0.05)
        raise ValueError("secret detail")


def app(extra=""):
    return App(Secure, Vault, Chat, Feed, tokens=TOKENS, config=CONFIG + extra)


async def ask(client, text, token=None, **headers):
    if token:
        headers.update(client.bearer(token))
    return await client.call("POST", "/graphql", {"query": text}, headers)


def codes(reply):
    return [error["extensions"]["code"] for error in reply.json.get("errors", [])]


async def test_a_field_passes_the_checks_of_its_route(serving):
    async with serving(app()) as (client, _):
        allowed = await ask(client, "{secureRead}", "reader")
        assert allowed.json == {"data": {"secureRead": "acme"}}
        for token, code in [(None, "E_UNAUTHORIZED"), ("forged", "E_UNAUTHORIZED"), ("other", "E_FORBIDDEN")]:
            refused = await ask(client, "{secureRead}", token)
            assert (codes(refused), refused.json["data"]) == ([code], {"secureRead": None}), token
        # Another tenant reads as itself, never as the first one.
        assert (await ask(client, "{secureMine}", "other")).json["data"] == {"secureMine": "globex"}
        # A route that the app does not have has no field, and no name is suggested.
        unknown = await ask(client, "{secureReads}", "reader")
        assert unknown.status == 422 and "secureRead " not in unknown.text


async def test_without_a_login_nothing_is_planned_when_no_field_is_public(serving):
    async with serving(App(Vault, tokens=TOKENS, config=CONFIG)) as (client, _):
        for text in ("{vaultGold", "{nothing}", "{__typename}"):
            for token in (None, "forged"):
                refused = await ask(client, text, token)
                assert (refused.status, codes(refused)) == (401, ["E_UNAUTHORIZED"]), (text, token)
        early = (await ask(client, "{vaultGold")).json["errors"][0]
        assert (await ask(client, "{vaultGold", "reader")).status == 400
        async with line(client) as one:
            one.start("1", "{vaultGold")
            heard = await one.hear()
            assert (heard["type"], heard["payload"][0]["extensions"]["code"]) == ("error", "E_UNAUTHORIZED")
    async with serving(app()) as (client, _):
        # One field is public, so a document is still read, and the field says the same words.
        assert (await ask(client, "{secureRead")).status == 400
        field = (await ask(client, "{secureRead}")).json["errors"][0]
        assert (field["message"], field["extensions"]["code"]) == (early["message"], early["extensions"]["code"])


async def test_guards_hold_and_a_session_never_shows(serving):
    async with serving(app()) as (client, _):
        assert (await ask(client, "{vaultGold}", "reader")).json == {"data": {"vaultGold": "gold"}}
        refused = await ask(client, "{vaultGold}", "other")
        assert (codes(refused), refused.json["data"]) == (["E_FORBIDDEN"], {"vaultGold": None})
    async with serving(app("[graphql]\nintrospection = true\n")) as (client, _):
        shown = await ask(client, "{__schema{types{fields{name}}}}")
        assert shown.status == 200 and "vaultGold" in shown.text and "chatRoom" not in shown.text
        hidden = await ask(client, "{chatRoom}")
        assert hidden.status == 422 and "chat.room" not in hidden.text.lower()


async def test_aliases_count_against_the_rate_of_the_route(serving):
    async with serving(app()) as (client, _):
        reply = await ask(client, "{a: secureLimited(n: 1) b: secureLimited(n: 2) c: secureLimited(n: 3)}", "reader")
        assert codes(reply) == ["E_RATE_LIMIT"]


async def test_a_page_of_another_website_cannot_run_a_mutation(serving):
    extra = '[security]\nsession_cookie = "__Host-session"\n'
    async with serving(app(extra)) as (client, _):
        RUNS.clear()
        cookie = {"cookie": "__Host-session=abc", "origin": "https://evil.example"}
        assert (await ask(client, "mutation { secureBuy }", **cookie)).status == 403
        form = await client.call("POST", "/graphql", "query=mutation%7BsecureBuy%7D",
                                 {"content-type": "application/x-www-form-urlencoded"})
        assert form.status == 415
        read = await client.call("GET", "/graphql?query=mutation%7BsecureBuy%7D")
        assert read.status == 405
        assert RUNS == []
        assert (await ask(client, "mutation { secureBuy }")).json == {"data": {"secureBuy": 1}}


PROTOCOL = "graphql-transport-ws"


class Line:
    """One socket of `graphql-transport-ws`, used with `await`."""

    def __init__(self, sock):
        self.sock = sock

    def say(self, **message):
        self.sock.send(json.dumps(message))

    def start(self, key, query):
        self.say(id=key, type="subscribe", payload={"query": query})

    async def hear(self):
        return await asyncio.to_thread(self.sock.message)

    async def closed(self):
        return (await asyncio.to_thread(self.sock.closed))[0]


@contextlib.asynccontextmanager
async def line(client, token=None, init=True, headers=None):
    offered = PROTOCOL if token is None else f"{PROTOCOL}, bearer.{token}"
    sent = {"Sec-WebSocket-Protocol": offered, **(headers or {})}
    sock = await asyncio.to_thread(Socket, client.port, "/graphql/ws", sent)
    made = Line(sock)
    try:
        if init:
            assert sock.status == 101, sock.head
            made.say(type="connection_init")
            assert await made.hear() == {"type": "connection_ack"}
        yield made
    finally:
        sock.close()


def refusal(message):
    assert message["type"] == "error", message
    return message["payload"][0]["extensions"]["code"]


async def ended(name):
    for _ in range(100):
        if name in ENDED:
            return True
        await asyncio.sleep(0.05)
    return False


async def test_a_subscription_gives_each_item_and_completes(serving):
    async with serving(app()) as (client, _):
        async with line(client, "reader") as one:
            one.start("1", "subscription { feedOrders(count: 2) }")
            for n in range(2):
                assert await one.hear() == {"id": "1", "type": "next", "payload": {"data": {"feedOrders": f"acme:{n}"}}}
            assert await one.hear() == {"id": "1", "type": "complete"}
            # A query over the same socket, and the id is free again.
            one.start("1", "{ secureRead }")
            assert (await one.hear())["payload"] == {"data": {"secureRead": "acme"}}
            assert await one.hear() == {"id": "1", "type": "complete"}


async def test_an_item_of_a_class_is_cut_to_the_fields_asked_for(serving):
    async with serving(app()) as (client, _):
        async with line(client) as one:
            one.start("1", "subscription { feedMoved(id: 5) { status } }")
            for status in ("packed", "shipped"):
                assert (await one.hear())["payload"] == {"data": {"feedMoved": {"status": status}}}
            assert await one.hear() == {"id": "1", "type": "complete"}
            one.start("2", "subscription { feedMoved(id: 5) { price } }")
            assert refusal(await one.hear()) == "E_VALIDATION"


@pytest.mark.parametrize(("token", "code"), [(None, "E_UNAUTHORIZED"), ("forged", "E_UNAUTHORIZED"), ("other", "E_FORBIDDEN")])
async def test_a_subscription_passes_the_checks_of_its_route(serving, token, code):
    async with serving(app()) as (client, _):
        async with line(client, token) as one:
            one.start("1", "subscription { feedOrders }")
            assert refusal(await one.hear()) == code


async def test_another_tenant_hears_only_its_own(serving):
    async with serving(app()) as (client, _):
        async with line(client, "other") as one:
            one.start("1", "subscription { feedMine }")
            assert (await one.hear())["payload"] == {"data": {"feedMine": "globex"}}


async def test_a_token_in_connection_init_is_refused(serving):
    async with serving(app()) as (client, _):
        async with line(client, init=False) as one:
            one.say(type="connection_init", payload={"Authorization": "Bearer reader"})
            said = await one.hear()
            assert said["type"] == "pong" and "bearer.TOKEN" in said["payload"]["message"]
            assert await one.closed() == 4403


async def test_a_page_of_another_website_cannot_open_a_socket(serving):
    async with serving(app()) as (client, _):
        async with line(client, init=False, headers={"Origin": "https://evil.example"}) as one:
            assert one.sock.status == 403


async def test_the_close_codes_of_the_protocol(serving):
    async with serving(app("[graphql]\ninit_timeout = 1\n")) as (client, _):
        async with line(client, init=False) as one:
            one.start("1", "{ __typename }")
            assert await one.closed() == 4401
        async with line(client, init=False) as one:
            assert await one.closed() == 4408
        async with line(client) as one:
            one.say(type="connection_init")
            assert await one.closed() == 4429
        async with line(client) as one:
            one.say(type="nonsense")
            assert await one.closed() == 4400
        async with line(client) as one:
            one.sock.send(b"{}", BINARY)
            assert await one.closed() == 4400
        async with line(client) as one:
            one.say(type="ping")
            assert await one.hear() == {"type": "pong"}


async def test_one_field_and_one_id(serving):
    async with serving(app()) as (client, _):
        async with line(client) as one:
            one.start("1", 'subscription { a: feedSilent(name: "a") b: feedSilent(name: "b") }')
            assert refusal(await one.hear()) == "E_VALIDATION"
            one.start("2", "subscription { feedSilent }")
            one.start("2", "subscription { feedSilent }")
            assert await one.closed() == 4409
        reply = await ask(client, "subscription { feedSilent }")
        assert reply.status == 400 and "/graphql/ws" in reply.text


async def test_too_many_at_once_are_refused(serving):
    async with serving(app("[graphql]\nmax_subscriptions = 1\n")) as (client, _):
        async with line(client) as one:
            one.start("1", "subscription { feedSilent }")
            one.start("2", "subscription { feedSilent }")
            said = await one.hear()
            assert (said["id"], refusal(said)) == ("2", "E_RATE_LIMIT")


async def test_complete_and_a_lost_connection_end_the_handler(serving):
    async with serving(app()) as (client, _):
        ENDED.clear()
        async with line(client) as one:
            one.start("1", 'subscription { feedSilent(name: "completed") }')
            one.start("2", 'subscription { feedSilent(name: "left") }')
            await asyncio.sleep(0.2)
            one.say(id="1", type="complete")
            assert await ended("completed") and "left" not in ENDED
        assert await ended("left")


async def test_a_slow_client_holds_the_handler_and_a_slow_stream_holds_nobody(serving):
    async with serving(app()) as (client, _):
        async with line(client) as one:
            one.start("quiet", "subscription { feedSilent }")
            one.start("fast", "subscription { feedEndless }")
            assert (await one.hear())["id"] == "fast"
            # Nothing is read now: the handler must stop producing.
            await asyncio.sleep(1)
            before = PRODUCED["count"]
            await asyncio.sleep(1)
            assert PRODUCED["count"] == before


async def test_an_error_in_the_middle_ends_the_subscription_without_its_words(serving):
    async with serving(app()) as (client, _):
        async with line(client) as one:
            one.start("1", "subscription { feedBreaks }")
            assert (await one.hear())["payload"] == {"data": {"feedBreaks": "one"}}
            said = await one.hear()
            assert refusal(said) == "E_INTERNAL" and "secret" not in json.dumps(said)


@dataclass
class Kept:
    seen: int = 0


@unit
class Shown:
    @query(public=True)
    def plain(self) -> int:
        return 1

    @query(public=True)
    def page(self) -> Html:
        return Html("<p>hi</p>")

    @command(public=True)
    def keep(self, kept: CookieSession[Kept]) -> None:
        pass


async def test_what_only_an_http_client_can_use_is_no_field(serving):
    extra = f'[graphql]\nintrospection = true\n[session]\nkey = "{"k" * 32}"\n'
    async with serving(App(Shown, config=CONFIG + extra)) as (client, _):
        shown = await ask(client, "{__schema{types{fields{name}}}}")
        assert shown.status == 200 and "shownPlain" in shown.text, shown.text
        assert "shownPage" not in shown.text and "shownKeep" not in shown.text, shown.text
        assert (await ask(client, "{shownPage}")).status == 422
        assert (await ask(client, "{shownPlain}")).json == {"data": {"shownPlain": 1}}
