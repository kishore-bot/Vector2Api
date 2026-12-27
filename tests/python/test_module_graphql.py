"""GraphQL made from the routes of an app: a field passes the checks of its route.
Needs the module `graphql` installed and VECTOR2_TEST_GRAPHQL set; otherwise it is
skipped."""

import os

import pytest

if not os.environ.get("VECTOR2_TEST_GRAPHQL"):
    pytest.skip("VECTOR2_TEST_GRAPHQL is not set", allow_module_level=True)

from vector2 import App, Call, Caller, Rate, Session, command, guard, query, session, unit  # noqa: E402
from conftest import TCP  # noqa: E402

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


def app(extra=""):
    return App(Secure, Vault, Chat, tokens=TOKENS, config=CONFIG + extra)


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
