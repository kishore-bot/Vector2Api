"""A request that writes with the `[session]` cookie needs an `Origin` of this server or of `[cors]`."""

import pytest

from vector2 import App, Reply, Request, command, query, raw, unit
from vector2.testing import TestApp
from vector2.web.sessions import COOKIE, Sessions

KEY = "k" * 40
OWN = "https://shop.example.com"
RUNS: list[str] = []


@unit(path="/s")
class Shop:
    @command(public=True)
    async def buy(self) -> int:
        RUNS.append("buy")
        return 1

    @raw("POST", "/plain", public=True)
    def plain(self, request: Request) -> Reply:
        RUNS.append("plain")
        return Reply(200)

    @query(public=True)
    async def look(self) -> int:
        return 1


async def test_who_may_write_with_the_cookie():
    app = App(Shop, config={"session": {"key": KEY},
                            "cors": {"origins": [OWN], "methods": ["GET", "POST"], "headers": ["content-type"]}})
    cookie = ("cookie", f"{COOKIE}={Sessions(KEY.encode()).seal({'u': '1'})}")
    async with TestApp(app) as client:
        async def send(method, path, *headers):
            return await client.request(method, path, headers=list(headers))

        for path in ("/s/buy", "/s/plain"):
            for extra in ([], [("origin", "https://evil.example")], [("origin", "null")],
                          [("origin", "https://evil.example"), ("sec-fetch-site", "cross-site")],
                          [("origin", "https://other.shop.example.com"), ("sec-fetch-site", "same-site")],
                          [("origin", OWN), ("origin", OWN)]):
                RUNS.clear()
                reply = await send("POST", path, cookie, *extra)
                assert reply.status == 403 and b"E_FORBIDDEN" in reply.body, (path, extra)
                assert RUNS == []
            for extra in ([("origin", OWN)], [("origin", "https://api.example"), ("sec-fetch-site", "same-origin")]):
                assert (await send("POST", path, cookie, *extra)).status == 200, (path, extra)
            # Without the cookie nothing changes, so signed calls of other services still arrive.
            assert (await send("POST", path)).status == 200
            assert (await send("POST", path, ("origin", "https://evil.example"))).status == 200
        assert (await send("GET", "/s/look", cookie)).status == 200


async def test_a_wildcard_of_cors_names_no_website():
    app = App(Shop, config={"session": {"key": KEY},
                            "cors": {"origins": ["*"], "methods": ["POST"], "headers": []}})
    cookie = ("cookie", f"{COOKIE}={Sessions(KEY.encode()).seal({'u': '1'})}")
    async with TestApp(app) as client:
        reply = await client.request("POST", "/s/buy", headers=[cookie, ("origin", "https://evil.example")])
        assert reply.status == 403


@pytest.mark.parametrize("host, origin, refused", [
    (b"api.example", b"https://api.example", False),
    (b"API.example:443", b"https://api.example", False),
    (b"api.example:8443", b"https://api.example:8443", False),
    (b"api.example", b"http://api.example", True),
    (b"api.example", b"https://api.example:8443", True),
])
def test_the_host_header_of_http_1_names_this_server(host, origin, refused):
    from vector2.web.write_origin import WriteOrigins

    request = Request("POST", "/", "", ((b"host", host), (b"origin", origin)), b"")
    assert WriteOrigins(frozenset()).refuses(request) is refused
