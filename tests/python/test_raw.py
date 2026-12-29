"""`@raw`: the request as it came and bytes out, with the same words about who
may enter as every other route."""

from dataclasses import dataclass

import pytest

from conftest import TCP, file_app
from vector2 import App, Caller, Header, Reply, Request, SetCookie, command, query, raw, unit
from vector2.errors import StartupError
from vector2.languages import Language

TOKENS = {
    "ann": Caller("one", "ann", ["raw:send"]),
    "bob": Caller("two", "bob", ["raw:send"]),
    "eve": Caller("one", "eve", []),
}


@unit(path="/r")
class Raw:
    @raw("POST", "/echo", public=True)
    async def echo(self, request: Request) -> Reply[bytes]:
        media = request.header("content-type")
        return Reply(request.body, media=None if media is None else media.split(";")[0])

    @raw("GET", "/seen/{id}", public=True)
    async def seen(self, id: int, request: Request) -> Reply[bytes]:
        lines = [f"{request.method} {request.path} {id} {request.query}"]
        lines += [f"{one.name}: {one.value}" for one in request.headers]
        lines += [f"pair {name}={value}" for name, value in request.query_pairs()]
        lines += [f"first {request.query_value('a')}", f"theme {request.cookie('theme')}"]
        lines += [f"many {request.header_all('x-many')}", repr(request)]
        return Reply("\n".join(lines).encode(), media="text/plain")

    @raw("GET", "/hidden", public=True)
    async def hidden(self, request: Request) -> Reply[bytes]:
        try:
            if request.query == "cookie":
                request.cookie("__Host-access")
            else:
                request.header("Authorization")
        except RuntimeError as error:
            return Reply(str(error).encode(), status=418)
        return Reply(b"shown")

    @raw("PUT", "/who", allow="raw:send")
    async def who(self, request: Request, caller: Caller) -> Reply[bytes]:
        return Reply(f"{caller.tenant} {caller.user_id} {len(request.body)}".encode())

    @raw("POST", "/signed")
    async def signed(self, caller: Caller) -> Reply[bytes]:
        return Reply(caller.user_id.encode())

    @raw("GET", "/answer", public=True)
    async def answer(self, request: Request) -> Reply[bytes]:
        status = int(request.query_value("status") or "200")
        name = request.query_value("header")
        headers = [] if name is None else [Header(name, "x")]
        cookies = [] if request.query_value("cookie") is None else [SetCookie(request.query_value("cookie"), "v")]
        body = b"" if status == 204 else b'{"error":1}'
        return Reply(body, headers=headers, cookies=cookies, status=status, media=request.query_value("media"))

    @raw("POST", "/slow", public=True)
    async def nothing(self) -> Reply[bytes]:
        return Reply(b"", status=204)


def _app(extra=""):
    return App(Raw, config=TCP + extra, tokens=TOKENS)


async def test_the_body_comes_and_goes_as_it_is(serving):
    async with serving(_app()) as (client, _):
        for body, kind in [(b"\x00\xff\r\n", "application/octet-stream"), (b"<a/>", "application/xml"), (b"{", "application/json")]:
            found = await client.call("POST", "/r/echo", body, {"content-type": kind})
            assert (found.status, found.body) == (200, body), found.body
            assert found.headers["content-type"].startswith(kind)
            assert found.headers["x-content-type-options"] == "nosniff"
        # No content type is fine, and the answer is then bytes.
        none = await client.call("POST", "/r/echo")
        assert (none.status, none.headers["content-type"]) == (200, "application/octet-stream")
        empty = await client.call("POST", "/r/slow")
        assert (empty.status, empty.body) == (204, b"")


async def test_the_request_shows_no_login(serving):
    async with serving(_app('[security]\nsession_cookie = "sid"\n')) as (client, _):
        headers = {
            "authorization": "Bearer ann", "proxy-authorization": "Basic c2VjcmV0", "dpop": "proof-secret",
            "cookie": "__Host-access=secret1; theme=dark; sid=secret2; __Host-refresh=secret3",
            "x-many": "1", "x-shop": "caf\u00e9",
        }
        found = await client.call("GET", "/r/seen/7?a=1+2&b=%C3%A9&a=3&unknown", headers=headers)
        assert found.status == 200, found.body
        text = found.body.decode()
        for secret in ["Bearer", "c2VjcmV0", "proof-secret", "secret1", "secret2", "secret3"]:
            assert secret not in text, secret
        assert "GET /r/seen/7 7 a=1+2&b=%C3%A9&a=3&unknown" in text
        assert "cookie: theme=dark" in text and "theme dark" in text
        assert "pair a=1 2\npair b=\u00e9\npair a=3\npair unknown=" in text and "first 1 2" in text
        assert "many ['1']" in text and "Request(GET /r/seen/7)" in text
        for query_ in ["", "?cookie"]:
            refused = await client.call("GET", f"/r/hidden{query_}")
            assert refused.status == 418 and b"caller: Caller" in refused.body, refused.body


async def test_who_may_enter_is_said_as_everywhere(serving):
    async with serving(_app()) as (client, _):
        assert (await client.call("PUT", "/r/who", "x")).status == 401
        assert (await client.call("PUT", "/r/who", "x", client.bearer("nobody"))).status == 401
        assert (await client.call("PUT", "/r/who", "x", client.bearer("eve"))).status == 403
        for token, wanted in [("ann", b"one ann 3"), ("bob", b"two bob 3")]:
            assert (await client.call("PUT", "/r/who", "abc", client.bearer(token))).body == wanted
        # Without a word a signed-in caller is needed.
        assert (await client.call("POST", "/r/signed")).status == 401
        assert (await client.call("POST", "/r/signed", headers=client.bearer("eve"))).body == b"eve"


async def test_the_limits_hold(serving):
    async with serving(_app("[limits]\nmax_body_bytes = 1000\n")) as (client, _):
        assert (await client.call("POST", "/r/echo", b"a" * 1000)).status == 200
        assert (await client.call("POST", "/r/echo", b"a" * 1001)).status == 413


async def test_another_website_cannot_write_with_the_cookie(serving):
    config = '[security]\nsession_cookie = "sid"\n[cors]\norigins = ["https://app.example"]\n'
    async with serving(_app(config)) as (client, _):
        for origin in ["https://evil.example", "null", None]:
            sent = {"cookie": "sid=1", **({"origin": origin} if origin else {})}
            assert (await client.call("POST", "/r/echo", b"x", sent)).status == 403, origin
        sent = {"cookie": "sid=1", "origin": "https://app.example"}
        assert (await client.call("POST", "/r/echo", b"x", sent)).status == 200


async def test_the_reply_keeps_off_what_the_engine_owns(serving):
    async with serving(_app()) as (client, _):
        teapot = await client.call("GET", "/r/answer?status=418&media=application/json&header=X-Own&cookie=theme")
        assert (teapot.status, teapot.body, teapot.headers["x-own"]) == (418, b'{"error":1}', "x")
        assert teapot.headers["content-type"].startswith("application/json")
        assert teapot.headers["set-cookie"].startswith("theme=v; Path=/; Secure")
        for bad in [
            "header=Content-Type", "header=Location", "header=Set-Cookie", "header=Content-Length",
            "header=Transfer-Encoding", "header=Access-Control-Allow-Origin", "header=ETag", "cookie=__Host-access",
            "status=101", "status=302", "status=600", "media=text", "media=a%2Fb%3Bx%3D1",
        ]:
            found = await client.call("GET", f"/r/answer?{bad}")
            assert found.status == 500 and "set-cookie" not in found.headers and "location" not in found.headers, bad
        assert (await client.call("GET", "/r/answer?status=204")).status == 204


@dataclass
class Body:
    a: int


def test_what_a_raw_route_cannot_take_stops_the_start():
    def case(method, words, verb="POST"):
        @unit(path="/x")
        class Wrong:
            y = raw(verb, "/y", public=True)(method)

        with pytest.raises(StartupError, match=words):
            App(Wrong, config=TCP)

    async def body(self, new: Body) -> Reply[bytes]: ...
    async def plain(self, n: int) -> Reply[bytes]: ...
    async def two(self, a: Request, b: Request) -> Reply[bytes]: ...
    async def json_out(self) -> Body: ...
    async def other(self) -> Reply[Body]: ...
    async def nothing(self) -> None: ...

    case(body, "Read the query, the headers and the body from the Request")
    case(plain, "Read the query")
    case(two, "one request")
    case(json_out, r"-> Reply\[bytes\]")
    case(other, r"-> Reply\[bytes\]")
    case(nothing, r"-> Reply\[bytes\]")

    async def spoken(self, language: Language) -> Reply[bytes]: ...

    case(spoken, "no Language")

    async def asks(self, request: Request) -> Body: ...

    @unit(path="/x")
    class NotRaw:
        y = command(path="/y", public=True)(asks)

    with pytest.raises(StartupError, match="only a @raw route takes the Request"):
        App(NotRaw, config=TCP)

    async def media(self) -> Reply[Body]:
        return Reply(Body(1), media="text/html")

    @unit(path="/x")
    class Typed:
        y = query(path="/y", public=True)(media)

    App(Typed, config=TCP)


async def test_the_test_client_the_description_and_a_module(tmp_path):
    from vector2.testing import Client

    app = file_app(tmp_path, TCP + '[modules]\nuse = ["testing"]\n', Raw, tokens=TOKENS)
    async with Client(app) as client:
        found = await client.post("/r/echo", content=b"\x00x", content_type="image/png")
        assert (found.status, found.body) == (200, b"\x00x")
        seen = await client.get("/r/seen/3?a=1", headers={"x-many": "2"}, cookies={"theme": "dark"})
        text = seen.body.decode()
        assert "GET /r/seen/3 3 a=1" in text and "many ['2']" in text and "theme dark" in text
        assert (await client.request("PUT", "/r/who", content=b"ab", caller=TOKENS["ann"])).body == b"one ann 2"
        assert (await client.request("PUT", "/r/who", content=b"ab", caller=TOKENS["eve"])).status == 403
        # A call by handler goes the way of a module, which a @raw route refuses.
        with pytest.raises(Exception, match="@raw"):
            await client.call(Raw.signed, caller=TOKENS["eve"])


async def test_the_api_description_lists_the_route(serving):
    async with serving(App(Raw, config=TCP + '[modules]\nuse = ["openapi"]\n', tokens=TOKENS)) as (client, _):
        paths = (await client.call("GET", "/openapi.json")).json["paths"]
        echo = paths["/r/echo"]["post"]
        assert list(echo["responses"]["200"]["content"]) == ["*/*"]
        assert "requestBody" not in echo
