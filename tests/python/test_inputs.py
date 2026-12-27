"""Headers and cookies as parameters, and lists and filter classes in the query:
what comes in, checked in Rust, with and without Python, over HTTP/1.1, HTTP/2
and HTTP/3. Needs the modules `sqlite`, `testing` and `openapi`, and curl."""

import asyncio
import json
import subprocess
import sys
from dataclasses import dataclass, field
from typing import Annotated, Literal

import pytest

from vector2 import (
    App, Caller, Cookie, Header, MaxLen, MinLen, Query, Range, Secret, command, guard, query, unit,
)
from vector2.errors import Invalid, StartupError

from conftest import TCP, file_app, make_tables

TOKENS = {"a": Caller("one", "ann")}
ANN = {"authorization": "Bearer a"}


@dataclass
class TaskFilter:
    state: Literal["open", "done"] = "open"
    owner: Annotated[str, MinLen(2)] | None = None
    size: Annotated[int, Range(1, 100)] = 20
    label: list[str] = field(default_factory=list)


@dataclass
class Span:
    low: int = 0
    high: int = 10

    def __post_init__(self):
        if self.low > self.high:
            raise ValueError("low is above high")


@dataclass
class Seen:
    shop: str
    agent: str | None
    theme: str
    tag: list[int]
    trace: list[str]


@dataclass
class Secrets:
    keys: list[Secret] = field(default_factory=list)


@guard
class Shops:
    async def allow(self, call) -> bool:
        return call.headers.get("X-Shop") != "closed"


@unit(path="/in")
class Ways:
    @query(public=True)
    def seen(
        self,
        shop: Annotated[str, Header("X-Shop"), MaxLen(10)],
        user_agent: Annotated[str | None, Header()] = None,
        theme: Annotated[Literal["light", "dark"], Cookie("theme")] = "light",
        tag: Annotated[list[int], Query()] = [],
        x_trace: Annotated[list[str], Header()] = (),
    ) -> Seen:
        tag.append(len(tag))
        return Seen(shop, user_agent, theme, tag, list(x_trace))

    @query(public=True)
    def filtered(self, filters: Annotated[TaskFilter, Query()]) -> TaskFilter:
        return filters

    @query(public=True)
    def span(self, span: Annotated[Span, Query()]) -> Span:
        return span

    @query(public=True)
    def needed(self, tag: Annotated[list[str], Query(), MaxLen(3)]) -> list[str]:
        return tag

    @query(public=True)
    def body_list(self, tag: list[str]) -> list[str]:
        return tag


@unit(path="/guarded", guards=(Shops,))
class Guarded:
    @query(public=True)
    def get(self, shop: Annotated[str, Header("X-Shop")] = "open") -> str:
        return shop


CONFIG = TCP


def app(**more):
    return App(Ways, Guarded, tokens=TOKENS, config=CONFIG, **more)


def problems(reply):
    return [(one["in"], one["field"], one["rule"]) for one in reply.json["error"]["fields"]]


async def test_headers_and_cookies(serving):
    async with serving(app()) as (client, _):
        get = client.call
        sent = {"x-shop": "tea", "user-agent": "t/1", "cookie": 'a=1; theme="dark"', "X-Trace": "one"}
        reply = await get("GET", "/in/seen?tag=1&tag=2", headers=sent)
        assert reply.status == 200, reply.text
        assert reply.json == {"shop": "tea", "agent": "t/1", "theme": "dark", "tag": [1, 2, 2], "trace": ["one"]}
        vary = reply.headers["vary"].lower()
        assert all(name in vary for name in ("x-shop", "user-agent", "cookie", "x-trace")), vary
        # Defaults, and a list default that the handler changes stays its own.
        for _ in range(2):
            reply = await get("GET", "/in/seen", headers={"x-shop": "tea"})
            assert reply.json == {"shop": "tea", "agent": None, "theme": "light", "tag": [0], "trace": []}
        reply = await get("GET", "/in/seen")
        assert (reply.status, problems(reply)) == (422, [("header", "X-Shop", "required")])
        reply = await get("GET", "/in/seen", headers={"x-shop": "a" * 11, "cookie": "theme=blue"})
        assert problems(reply) == [("header", "X-Shop", "max_length"), ("cookie", "theme", "one_of")]
        reply = await get("GET", "/in/seen", headers={"x-shop": "a", "cookie": "theme=dark; theme=dark"})
        assert problems(reply) == [("cookie", "theme", "duplicate")]


def raw(port, *words) -> str:
    done = subprocess.run(
        ["curl", "-sk", "-w", "\n%{http_code} %{http_version}", *words], capture_output=True, text=True, timeout=20
    )
    assert done.returncode == 0, done.stderr
    return done.stdout


async def test_headers_over_each_protocol(tmp_path):
    served = App(Ways, config="[server]\nhttp_tcp = true\n")
    async with served.serve(port=0) as server:
        url = f"https://localhost:{server.port}/in/seen"
        for version in ("--http1.1", "--http2", "--http3-only"):
            words = (version, "-H", "X-Shop: tea", "-H", "X-Trace: a", "-H", "X-Trace: b", "--cookie", "theme=dark", url)
            out = await asyncio.to_thread(raw, server.port, *words)
            body, said = out.rsplit("\n", 1)
            assert said.split()[0] == "200", out
            assert said.split()[1] == {"--http1.1": "1.1", "--http2": "2", "--http3-only": "3"}[version]
            assert (json.loads(body)["trace"], json.loads(body)["theme"]) == (["a", "b"], "dark")
            # The same header twice where one value is taken.
            out = await asyncio.to_thread(raw, server.port, version, "-H", "X-Shop: a", "-H", "X-Shop: b", url)
            assert '"rule":"duplicate"' in out and out.rsplit("\n", 1)[1].startswith("422"), out


async def test_lists_and_filters(serving):
    async with serving(app()) as (client, _):
        get = client.call
        reply = await get("GET", "/in/filtered?state=done&label=a&label=b&size=3")
        assert reply.json == {"state": "done", "owner": None, "size": 3, "label": ["a", "b"]}, reply.text
        reply = await get("GET", "/in/filtered")
        assert reply.json == {"state": "open", "owner": None, "size": 20, "label": []}
        reply = await get("GET", "/in/filtered?state=x&owner=a&size=101&nope=1")
        assert problems(reply) == [
            ("query", "state", "one_of"), ("query", "owner", "min_length"), ("query", "size", "max"),
            ("query", "nope", "unknown"),
        ], reply.text
        reply = await get("GET", "/in/filtered?size=1&size=2")
        assert problems(reply) == [("query", "size", "duplicate")]
        reply = await get("GET", "/in/span?low=5&high=1")
        assert (reply.status, problems(reply)) == (422, [("query", "", "check")]), reply.text
        reply = await get("GET", "/in/needed?tag=a&tag=b")
        assert reply.json == ["a", "b"]
        assert problems(await get("GET", "/in/needed")) == [("query", "tag", "required")]
        assert problems(await get("GET", "/in/needed?tag=a&tag=b&tag=c&tag=d")) == [("query", "tag", "max_items")]
        many = "&".join("tag=1" for _ in range(101))
        reply = await get("GET", f"/in/seen?{many}", headers={"x-shop": "a"})
        assert problems(reply) == [("query", "tag", "max_items")]
        reply = await get("GET", "/in/seen?tag=1&tag=x", headers={"x-shop": "a"})
        assert problems(reply) == [("query", "tag[1]", "type")]
        # A list without Query() is still the body of a QUERY.
        reply = await get("QUERY", "/in/body-list", ["a"])
        assert reply.json == ["a"], reply.text


async def test_a_guard_sees_the_declared_headers(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/guarded/get", headers={"x-shop": "tea"})).json == "tea"
        assert (await client.call("GET", "/guarded/get", headers={"x-shop": "closed"})).status == 403
        assert (await client.call("GET", "/guarded/get")).status == 200


@pytest.mark.parametrize(
    ("hint", "default", "said"),
    [
        (Annotated[str, Header("Authorization")], ..., "caller: Caller"),
        (Annotated[str, Header("Cookie")], ..., "Cookie("),
        (Annotated[str, Header("DPoP")], ..., "checks the proof"),
        (Annotated[str, Header("Idempotency-Key")], ..., "once=True"),
        (Annotated[str, Header("X-Forwarded-For")], ..., "ClientAddress"),
        (Annotated[str, Header("a b")], ..., "not the name of a header"),
        (Annotated[str, Header("X-Shop", "tea")], ..., "has no value"),
        (Annotated[str, Cookie("__Host-access")], ..., "login of the app"),
        (Annotated[list[str], Cookie("t")], ..., "a cookie has one value"),
        (Annotated[list[str], Query(), MaxLen(200)], ..., "at most 100"),
        (Annotated[list[list[str]], Query()], ..., "single values"),
        (Annotated[TaskFilter, Query()], TaskFilter(), "always built"),
        (Annotated[TaskFilter, Header("X")], ..., "Query()"),
        (Annotated[Secret, Query()], ..., "is a Secret"),
        (Annotated[list[Secret], Query()], ..., "is a Secret"),
        (Annotated[Secrets, Query()], ..., "is a Secret"),
    ],
    ids=str,
)
async def test_refused_at_the_start(hint, default, said):
    async def get(self, value: hint) -> str:
        return ""

    if default is not ...:
        get.__defaults__ = (default,)

    @unit
    class Bad:
        pass

    Bad.get = query(public=True)(get)
    with pytest.raises(StartupError) as error:
        async with App(Bad, config=CONFIG).serve(port=0):
            pass
    assert said in str(error.value)


async def test_openapi_and_cors(serving):
    config = TCP + '[modules]\nuse = ["openapi"]\n[cors]\norigins = ["https://a.example"]\n'
    async with serving(App(Ways, config=config)) as (client, _):
        made = (await client.call("GET", "/openapi.json")).json
        said = {(one["in"], one["name"]): one for one in made["paths"]["/in/seen"]["get"]["parameters"]}
        assert said[("header", "X-Shop")]["required"] and said[("header", "X-Shop")]["schema"]["maxLength"] == 10
        assert not said[("cookie", "theme")]["required"]
        assert said[("query", "tag")]["schema"]["type"] == "array"
        assert ("header", "User-Agent") in said and ("header", "X-Trace") in said
        filtered = made["paths"]["/in/filtered"]["get"]
        assert sorted(one["name"] for one in filtered["parameters"]) == ["label", "owner", "size", "state"]
        assert "requestBody" not in filtered
        asked = {
            "origin": "https://a.example", "access-control-request-method": "GET",
            "access-control-request-headers": "x-shop",
        }
        reply = await client.call("OPTIONS", "/in/seen", headers=asked)
        assert reply.status == 204 and "x-shop" in reply.headers["access-control-allow-headers"], reply.text


async def test_the_test_client(tmp_path):
    from vector2.testing import Client

    served = file_app(tmp_path, '[server]\n[modules]\nuse = ["testing"]\n', Ways)
    async with Client(served) as client:
        reply = await client.get(
            "/in/seen?tag=4&tag=5", headers={"x-shop": "tea", "X-Trace": ["a", "b"]}, cookies={"theme": "dark"}
        )
        assert reply.json == {"shop": "tea", "agent": None, "theme": "dark", "tag": [4, 5, 2], "trace": ["a", "b"]}, reply.body
        reply = await client.get("/in/seen")
        assert reply.status == 422
        with pytest.raises(Invalid, match="x-other"):
            await client.get("/in/seen", headers={"x-other": "1"})
        made = await client.call(Ways.seen, "tea", theme="dark", tag=[1])
        assert (made.shop, made.theme, made.tag) == ("tea", "dark", [1, 1])
        made = await client.call(Ways.filtered, TaskFilter(state="done", label=["x"]))
        assert made == TaskFilter(state="done", label=["x"])
        reply = await client.get("/in/filtered?label=a&label=b")
        assert reply.json["label"] == ["a", "b"]


async def test_without_python_the_same(tmp_path, serving):
    database = (tmp_path / "inputs_test.db").as_posix()
    (tmp_path / "shown.py").write_text(APP.replace("DATABASE", database), encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "shown.py:app"], cwd=tmp_path, capture_output=True, text=True
    )
    assert "GET /items/direct: without Python" in done.stdout, done.stdout + done.stderr
    assert "GET /items/python: through Python" in done.stdout, done.stdout
    assert "GET /items/filtered: without Python" in done.stdout, done.stdout
    sys.path.insert(0, str(tmp_path))
    try:
        import shown
    finally:
        sys.path.remove(str(tmp_path))
    await make_tables(shown.app, tmp_path)
    async with serving(shown.app) as (client, _):
        for name, size in (("tea", 1), ("tea", 5), ("cup", 2)):
            added = await client.call("POST", f"/items/add?name={name}&size={size}", None, ANN)
            assert added.status == 200, added.text
        for path, headers in (
            ("", {"x-shop": "tea"}),
            ("?size=1&size=2", {"x-shop": "tea"}),
            ("?size=5", {"x-shop": "tea", "cookie": "least=3"}),
            ("", {"x-shop": "tea", "cookie": "least=3"}),
            ("?size=x", {"x-shop": "tea"}),
            ("", {}),
            ("", {"x-shop": "tea", "cookie": "least=-1"}),
        ):
            one = await client.call("GET", f"/items/direct{path}", headers={**ANN, **headers})
            two = await client.call("GET", f"/items/python{path}", headers={**ANN, **headers})
            assert (one.status, one.body) == (two.status, two.body), (path, headers, one.text, two.text)
            assert one.headers.get("vary") == two.headers.get("vary")
        one = await client.call("GET", "/items/direct?size=1&size=5", headers={**ANN, "x-shop": "tea"})
        assert [item["size"] for item in one.json] == [1, 5]
        for path in ("", "?name=cup", "?name=tea&size=5", "?name=tea&size=1&size=2", "?size=x", "?nope=1"):
            one = await client.call("GET", f"/items/filtered{path}", headers=ANN)
            two = await client.call("GET", f"/items/filtered-python{path}", headers=ANN)
            assert (one.status, one.body) == (two.status, two.body), (path, one.text, two.text)
        # The header is part of what `@cached` keeps.
        for shop, sizes in (("tea", [1, 5]), ("cup", [2]), ("tea", [1, 5])):
            reply = await client.call("GET", "/items/kept", headers={**ANN, "x-shop": shop})
            assert [item["size"] for item in reply.json] == sizes, reply.text
        # And of what `share=True` joins, and of an Idempotency-Key.
        keyed = {**ANN, "idempotency-key": "k1", "x-shop": "tea"}
        first = await client.call("POST", "/items/once", None, keyed)
        again = await client.call("POST", "/items/once", None, keyed)
        other = await client.call("POST", "/items/once", None, {**keyed, "x-shop": "cup"})
        assert (first.status, again.status, again.body) == (200, 200, first.body), first.text
        assert (other.status, other.error) == (422, "E_IDEMPOTENCY_KEY"), other.text


APP = '''from dataclasses import dataclass, field
from typing import Annotated

from vector2 import App, Caller, Cookie, Header, Query, Range, command, query, unit
from vector2.db import Model, add, cached, db, find, key


@dataclass
class Wanted:
    name: str = "tea"
    size: list[int] = field(default_factory=list)


class Item(Model, table="inputs_item"):
    id: int = key()
    name: str
    size: int


@unit(path="/items")
class Items:
    @db
    @command(path="/add")
    def add_one(self, name: str, size: int) -> Item:
        return add(Item(name=name, size=size))

    @db
    @query(path="/direct")
    def direct(
        self,
        shop: Annotated[str, Header("X-Shop")],
        size: Annotated[list[int], Query()] = [],
        least: Annotated[int, Cookie("least"), Range(min=0)] = 0,
    ) -> list[Item]:
        return find(Item, where=[Item.name == shop, Item.size >= least], order=Item.size)

    @query(path="/python")
    async def python(
        self,
        shop: Annotated[str, Header("X-Shop")],
        size: Annotated[list[int], Query()] = [],
        least: Annotated[int, Cookie("least"), Range(min=0)] = 0,
    ) -> list[Item]:
        found = await self.direct(shop, size, least)
        return [*found]

    @db
    @query(path="/filtered", public=False)
    def filtered(self, filters: Annotated[Wanted, Query()]) -> list[Item]:
        return find(Item, where=[Item.name == filters.name, Item.size >= 0], order=Item.size)

    @query(path="/filtered-python")
    async def filtered_python(self, filters: Annotated[Wanted, Query()]) -> list[Item]:
        found = await self.filtered(filters)
        return [*found]

    @cached(seconds=60)
    @db
    def of_shop(self, shop: str) -> list[Item]:
        return find(Item, where=[Item.name == shop], order=Item.size)

    @query(share=True)
    async def kept(self, shop: Annotated[str, Header("X-Shop")]) -> list[Item]:
        return await self.of_shop(shop)

    @command(path="/once", once=True)
    async def once(self, shop: Annotated[str, Header("X-Shop")]) -> list[Item]:
        return await self.of_shop(shop)

    @db
    def touch(self) -> int:
        return 1


app = App(Items, tokens={"a": Caller("one", "ann")}, config="""[server]
http_tcp = true
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "DATABASE"
""")
'''


def test_vector2_call_sends_headers_and_cookies(tmp_path):
    (tmp_path / "called.py").write_text(CALLED, encoding="utf-8")
    words = ["-m", "vector2", "call", "GET", "/seen", "--app", "called.py:app",
             "--header", "X-Shop: tea", "--header", "X-Shop: cup", "--cookie", "theme=dark"]
    done = subprocess.run(
        [sys.executable, *words], cwd=tmp_path, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert '["tea","cup","dark"]' in done.stdout, done.stdout + done.stderr


CALLED = '''from typing import Annotated

from vector2 import App, Cookie, Header, query, unit


@unit(path="/")
class Seen:
    @query(path="/seen", public=True)
    def seen(
        self, shop: Annotated[list[str], Header("X-Shop")], theme: Annotated[str, Cookie("theme")]
    ) -> list[str]:
        return [*shop, theme]


app = App(Seen)
'''


@pytest.mark.parametrize("words", [("serve",), ("check",)], ids=str)
async def test_the_cookie_of_the_sessions_is_not_read(tmp_path, words):
    config = TCP + '[security]\nsession_cookie = "sid"\n'

    async def get(self, sid: Annotated[str, Cookie("sid")]) -> str:
        return sid

    @unit
    class Bad:
        pass

    Bad.get = query(public=True)(get)
    if words == ("serve",):
        with pytest.raises(StartupError, match="holds the login"):
            async with App(Bad, config=config).serve(port=0):
                pass
        return
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    (tmp_path / "app.py").write_text(
        "from typing import Annotated\n\nfrom vector2 import App, Cookie, query, unit\n\n\n@unit\nclass Bad:\n"
        '    @query(public=True)\n    def get(self, sid: Annotated[str, Cookie("sid")]) -> str:\n        return sid\n'
        "\n\napp = App(Bad)\n",
        encoding="utf-8",
    )
    done = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True)
    assert done.returncode != 0 and "holds the login" in done.stdout + done.stderr, done.stdout + done.stderr
