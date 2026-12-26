"""Callers that a module names (`[auth]`), the switches of module routes, and the
start services. Needs the fixtures `who`, `who2` and `wholate` installed and
VECTOR2_TEST_WHO set; otherwise it is skipped."""

import os
from urllib.parse import quote

import pytest

if not os.environ.get("VECTOR2_TEST_WHO"):
    pytest.skip("VECTOR2_TEST_WHO is not set", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402
from vector2._engine import module_call  # noqa: E402
from vector2.errors import StartupError  # noqa: E402

GOOD = "__Host-refresh=r2; Secure; HttpOnly; Path=/; SameSite=Strict"
OWN = "https://api.example"


def config(*modules: str) -> str:
    used = ", ".join(f'"{name}"' for name in modules)
    return f"[server]\nhttp_tcp = true\n[modules]\nuse = [{used}]\n[cors]\norigins = [\"{OWN}\"]\n"


@unit
class Secure:
    @query
    async def me(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id, *caller.permissions]

    @query(allow="write")
    async def change(self) -> str:
        return "changed"

    @query(public=True)
    async def seen(self) -> list[int]:
        return module_call("who.seen/1", ())


def bearer(token: str) -> dict:
    return {"authorization": f"Bearer {token}"}


async def test_the_modules_are_asked_in_the_order_of_use(serving):
    for modules, first in ((("who", "who2"), "who"), (("who2", "who"), "who2")):
        async with serving(App(Secure, config=config(*modules))) as (client, _):
            reply = await client.call("GET", "/secure/me", headers=bearer("both.ann"))
            assert reply.json == [first, "ann", "read", "write"], reply.body
            reply = await client.call("GET", "/secure/me", headers=bearer("who2.bo"))
            assert reply.json[0] == "who2", reply.body


async def test_a_cap_limits_the_caller_and_what_it_may(serving):
    async with serving(App(Secure, config=config("who"))) as (client, _):
        reply = await client.call("GET", "/secure/me", headers=bearer("key.ann"))
        assert reply.json == ["who", "ann", "read"], reply.body
        reply = await client.call("GET", "/secure/change", headers=bearer("key.ann"))
        assert reply.status == 403
        reply = await client.call("GET", "/who/me", headers=bearer("key.ann"))
        assert reply.text == "asker=who/ann/read/true", reply.body


async def test_unknown_is_401_and_unavailable_is_503_unless_another_says_yes(serving):
    async with serving(App(Secure, config=config("who", "who2"))) as (client, _):
        for token, status in (("no.zed", 401), ("down.zed", 503), ("maybe.zed", 200), ("empty.zed", 503)):
            reply = await client.call("GET", "/secure/me", headers=bearer(token))
            assert reply.status == status, (token, reply.body)
            assert status == 200 or "zed" not in reply.text


async def test_a_late_answer_is_never_a_yes(serving):
    async with serving(App(Secure, config=config("wholate"))) as (client, _):
        reply = await client.call("GET", "/secure/me", headers=bearer("any.ann"))
        assert reply.status == 503, reply.body


async def test_the_cookie_holds_the_token_and_the_header_wins(serving):
    async with serving(App(Secure, config=config("who"))) as (client, _):
        cookie = {"cookie": "__Host-access=who.ann"}
        assert (await client.call("GET", "/secure/me", headers=cookie)).status == 200
        wrong = {**cookie, **bearer("no.ann")}
        assert (await client.call("GET", "/secure/me", headers=wrong)).status == 401
        foreign = {**cookie, "origin": "https://evil.example"}
        assert (await client.call("GET", "/secure/me", headers=foreign)).status == 403


async def test_a_route_gets_only_its_cookies_and_the_client(serving):
    async with serving(App(Secure, config=config("who"))) as (client, _):
        sent = {"cookie": "__Host-refresh=r1; other=o"}
        reply = await client.call("GET", "/who/refresh", headers=sent)
        assert reply.text == "cookie:__Host-refresh=r1\nclient:address=127.0.0.1\nasker=-", reply.body
        twice = {"cookie": "__Host-refresh=r1; __Host-refresh=r2"}
        assert (await client.call("GET", "/who/refresh", headers=twice)).status == 400
        for origin, status in ((None, 403), ("https://evil.example", 403), (OWN, 200)):
            headers = sent if origin is None else {**sent, "origin": origin}
            reply = await client.call("POST", "/who/refresh", headers=headers)
            assert reply.status == status, (origin, reply.body)


async def test_a_set_cookie_needs_its_guards_and_is_not_stored(serving):
    async with serving(App(Secure, config=config("who"))) as (client, _):
        reply = await client.call("POST", f"/who/login?set={quote(GOOD, safe='')}")
        assert reply.status == 200, reply.body
        assert reply.headers["set-cookie"] == GOOD
        assert reply.headers["cache-control"] == "no-store"
        weak = quote("__Host-refresh=r2; Path=/", safe="")
        reply = await client.call("POST", f"/who/login?set={weak}")
        assert reply.status == 500 and "set-cookie" not in reply.headers
        foreign = {"origin": "https://evil.example"}
        assert (await client.call("POST", "/who/login", headers=foreign)).status == 403
        # Three a minute for one address.
        assert (await client.call("POST", "/who/login")).status == 429


async def test_prepare_and_ready_run_once_at_each_start(serving):
    async with serving(App(Secure, config=config("who"))) as (client, _):
        assert (await client.call("GET", "/secure/seen")).json == [1, 1]


async def test_a_failed_ready_stops_the_start(serving, monkeypatch):
    monkeypatch.setenv("VECTOR2_TEST_WHO_FAIL", "1")
    with pytest.raises(StartupError, match="who was told to fail"):
        async with serving(App(Secure, config=config("who"))):
            pass


def test_tokens_and_an_auth_module_together_are_refused():
    with pytest.raises(StartupError, match="both say who a caller is"):
        App(Secure, tokens={"a": Caller("t", "u")}, config=config("who"))


def marked(*more) -> type:
    """A query with the mark of a `@db` function, as the db module makes it."""

    @unit
    class Marked:
        @query(public=True)
        async def listed(self) -> list[int]:
            return []

    Marked.listed.__vector_direct__ = (Marked.listed, "who.seen/1", "", 0, False, *more)
    return Marked


async def test_a_query_that_writes_is_refused(serving):
    with pytest.raises(StartupError, match="is a query, but its @db function writes"):
        async with serving(App(marked(True), config=config("who"))):
            pass


async def test_a_mark_of_five_items_counts_as_not_writing(serving):
    for more in ((), (False,)):
        async with serving(App(marked(*more), config=config("who"))):
            pass
