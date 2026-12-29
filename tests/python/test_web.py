"""`[cors]`, the check of writes with a session cookie, the security headers and
`@versioned`: all of them work in Rust, on every answer and before any handler."""

import asyncio
import http.client
from datetime import date

import pytest

from vector2 import App, Caller, StartupError, command, query, unit, versioned
from conftest import _TLS, TCP

APP = "https://app.example.com"
CORS = TCP + f'[cors]\norigins = ["{APP}"]\nmethods = ["GET", "POST"]\nheaders = ["content-type"]\n'
RUNS: list[str] = []


@unit(path="/shop")
class Shop:
    @query(public=True)
    def look(self) -> int:
        return 1

    @query
    def mine(self, caller: Caller) -> str:
        return caller.tenant

    @command(public=True)
    def buy(self) -> int:
        RUNS.append("buy")
        return 1


TOKENS = {"t": Caller("acme", "u1")}


def _fetch(port, method, path, headers):
    conn = http.client.HTTPSConnection("127.0.0.1", port, context=_TLS, timeout=10)
    try:
        conn.request(method, path, headers=headers)
        response = conn.getresponse()
        response.read()
        found: dict[str, list[str]] = {}
        for name, value in response.getheaders():
            found.setdefault(name.lower(), []).append(value)
        return response.status, found
    finally:
        conn.close()


async def fetch(client, method, path, **headers):
    """Status and every header line. `access_control_request_method` is a header name."""
    sent = {name.replace("_", "-"): value for name, value in headers.items()}
    return await asyncio.to_thread(_fetch, client.port, method, path, sent)


def shop(config):
    return App(Shop, tokens=TOKENS, config=config)


async def test_a_listed_origin_gets_cors_on_answers_and_errors(serving):
    async with serving(shop(CORS)) as (client, _):
        for path, expected in [("/shop/look", 200), ("/shop/mine", 401), ("/nothing", 404)]:
            status, found = await fetch(client, "GET", path, origin=APP)
            assert status == expected, path
            assert found["access-control-allow-origin"] == [APP], path
            assert "Origin" in found["vary"], path


async def test_another_origin_gets_no_cors_but_the_vary(serving):
    async with serving(shop(CORS)) as (client, _):
        for headers in [{}, {"origin": "https://evil.example"}, {"origin": "null"}]:
            status, found = await fetch(client, "GET", "/shop/look", **headers)
            assert status == 200
            assert "access-control-allow-origin" not in found, headers
            assert found["vary"] == ["Origin"], headers


async def test_a_preflight_needs_no_token_and_no_route(serving):
    async with serving(shop(CORS)) as (client, _):
        for path in ["/shop/mine", "/nothing"]:
            status, found = await fetch(
                client, "OPTIONS", path, origin=APP, access_control_request_method="POST",
                access_control_request_headers="Content-Type",
            )
            assert status == 204, path
            assert found["access-control-allow-origin"] == [APP]
            assert found["access-control-allow-methods"] == ["GET, POST"]
            assert found["access-control-allow-headers"] == ["content-type"]
            assert found["access-control-max-age"] == ["600"]


async def test_a_refused_preflight_is_403_and_only_an_allowed_origin_gets_cors(serving):
    async with serving(shop(CORS)) as (client, _):
        status, found = await fetch(client, "OPTIONS", "/shop/buy", origin=APP, access_control_request_method="PUT")
        assert status == 403
        assert found["access-control-allow-origin"] == [APP]
        status, found = await fetch(
            client, "OPTIONS", "/shop/buy", origin="https://evil.example", access_control_request_method="POST",
        )
        assert status == 403
        assert "access-control-allow-origin" not in found


async def test_any_origin_is_a_star_on_every_answer(serving):
    async with serving(shop(TCP + '[cors]\norigins = ["*"]\n')) as (client, _):
        status, found = await fetch(client, "GET", "/shop/look")
    assert found["access-control-allow-origin"] == ["*"]
    assert "vary" not in found


async def test_without_settings_there_are_no_cors_headers(serving):
    async with serving(shop(TCP)) as (client, _):
        status, found = await fetch(client, "GET", "/shop/look", origin=APP)
    assert status == 200
    assert "access-control-allow-origin" not in found
    assert "vary" not in found


@pytest.mark.parametrize("bad", [
    'origins = ["app.example.com"]',
    'origins = ["https://app.example.com/path"]',
    'origins = ["*"]\ncredentials = true',
    'origins = ["*", "https://app.example.com"]',
])
def test_a_wrong_cors_setting_stops_the_start(bad):
    with pytest.raises(StartupError, match="cors"):
        shop(TCP + f"[cors]\n{bad}\n")


async def test_a_write_with_the_session_cookie_needs_a_website_that_may(serving):
    config = CORS + '[security]\nsession_cookie = "__Host-session"\n'
    cookie = "__Host-session=abc"
    async with serving(shop(config)) as (client, _):
        for headers in [{}, {"origin": "https://evil.example"}, {"origin": "null"},
                        {"origin": "https://other.example", "sec_fetch_site": "same-site"}]:
            RUNS.clear()
            status, _ = await fetch(client, "POST", "/shop/buy", cookie=cookie, **headers)
            assert status == 403, headers
            assert RUNS == [], headers
        for headers in [{"origin": APP}, {"origin": "https://api.example", "sec_fetch_site": "same-origin"}]:
            status, _ = await fetch(client, "POST", "/shop/buy", cookie=cookie, **headers)
            assert status == 200, headers
        # Without the cookie nothing changes, and a read is never refused.
        status, _ = await fetch(client, "POST", "/shop/buy", origin="https://evil.example")
        assert status == 200
        status, _ = await fetch(client, "GET", "/shop/look", cookie=cookie, origin="https://evil.example")
        assert status == 200


async def test_every_answer_has_the_security_headers(serving):
    async with serving(shop(TCP)) as (client, _):
        for path in ["/shop/look", "/nothing"]:
            _, found = await fetch(client, "GET", path)
            assert found["x-content-type-options"] == ["nosniff"]
            assert found["x-frame-options"] == ["DENY"]
            assert found["referrer-policy"] == ["no-referrer"]
            assert "strict-transport-security" not in found, "dev has no HSTS"


@versioned(1, deprecated=date(2026, 1, 1))
@unit(path="/hello")
class Old:
    @query(public=True)
    def greet(self) -> str:
        return "old"


@versioned(2)
@unit(path="/hello")
class New:
    @query(public=True)
    def greet(self) -> str:
        return "new"


@versioned(1, deprecated=date(2026, 1, 1), sunset=date(2026, 6, 2))
@unit(path="/bye")
class Retired:
    @query(public=True)
    def greet(self) -> str:
        RUNS.append("retired")
        return "never"


async def test_versions_have_their_own_paths_and_say_when_they_are_old(serving):
    app = App(Old, New, config=TCP)
    async with serving(app) as (client, _):
        status, found = await fetch(client, "GET", "/v1/hello/greet")
        assert status == 200
        assert found["deprecation"] == ["@1767225600"]
        assert "sunset" not in found
        status, found = await fetch(client, "GET", "/v2/hello/greet")
        assert status == 200
        assert "deprecation" not in found
        status, _ = await fetch(client, "GET", "/v3/hello/greet")
        assert status == 404


async def test_a_retired_version_answers_410_and_runs_nothing(serving):
    RUNS.clear()
    async with serving(App(Retired, config=TCP)) as (client, _):
        status, found = await fetch(client, "GET", "/v1/bye/greet")
        reply = await client.call("GET", "/v1/bye/greet")
    assert status == 410
    assert reply.error == "E_RETIRED"
    assert found["sunset"] == ["Tue, 02 Jun 2026 00:00:00 GMT"]
    assert RUNS == []


@pytest.mark.parametrize("arguments, message", [
    ({"number": 0}, "whole number"),
    ({"number": True}, "whole number"),
    ({"number": 1, "sunset": date(2027, 1, 1)}, "needs deprecated="),
    ({"number": 1, "deprecated": date(2027, 1, 1), "sunset": date(2027, 1, 1)}, "later than"),
    ({"number": 1, "deprecated": "2027-01-01"}, "needs a date"),
])
def test_a_wrong_version_stops_the_start(arguments, message):
    @versioned(**arguments)
    @unit(path="/wrong")
    class Wrong:
        @query(public=True)
        def ping(self) -> str:
            return "pong"

    with pytest.raises(StartupError, match=message):
        App(Wrong, config=TCP)


def test_a_unit_has_one_version_and_one_prefix():
    @versioned(2)
    @versioned(1)
    @unit(path="/twice")
    class Twice:
        @query(public=True)
        def ping(self) -> str:
            return "pong"

    @versioned(2)
    @unit(path="/v1/orders")
    class Prefixed:
        @query(public=True)
        def ping(self) -> str:
            return "pong"

    with pytest.raises(StartupError, match="already has a version"):
        App(Twice, config=TCP)
    with pytest.raises(StartupError, match="already starts with a version"):
        App(Prefixed, config=TCP)
