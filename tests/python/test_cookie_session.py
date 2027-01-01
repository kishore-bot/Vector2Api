"""`CookieSession[T]`: values that the browser keeps in a sealed cookie."""

import asyncio
import http.client
import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import AsyncIterator
from dataclasses import dataclass, field, make_dataclass
from typing import Annotated, Protocol

import pytest

from conftest import _TLS, TCP, Reply as Answer, file_app, make_tables
from vector2 import (
    App, Caller, Cookie, CookieSession, Created, File, Forbidden, Form, MaxLen, NoContent, Redirect, Reply, Request,
    Secret, SetCookie, StartupError, Wrapped, command, contract, on_error, on_success, query, raw, service, session,
    settings, stream, unit,
)

KEY = "0123456789abcdef0123456789abcdef"
OTHER = "fedcba9876543210fedcba9876543210"
CART = "__Host-s-cart"


@dataclass
class Cart:
    items: list[int]
    theme: str = "light"
    note: Annotated[str, MaxLen(9000)] = ""


@dataclass
class Look:
    dark: bool = False


@dataclass
class Seen:
    items: list[int] | None


def config(extra: str = "", key: str = KEY) -> str:
    return f'{TCP}[session]\nkey = "{key}"\n{extra}'


@service
class Shelf:
    def put(self, cart: CookieSession[Cart], item: int) -> None:
        now = cart.data or Cart(items=[])
        cart.save(Cart(items=[*now.items, item], theme=now.theme))


@unit(path="/s")
class Shop:
    shelf: Shelf

    @command(path="/add/{item}", public=True)
    async def add(self, item: int, cart: CookieSession[Cart]) -> Seen:
        now = cart.data or Cart(items=[])
        cart.save(Cart(items=[*now.items, item]))
        return Seen(cart.data.items)

    @query(path="/see", public=True)
    async def see(self, cart: CookieSession[Cart]) -> Seen:
        return Seen(cart.data.items if cart.data else None)

    @command(path="/clear", public=True)
    async def clear(self, cart: CookieSession[Cart]) -> None:
        cart.clear()

    @command(path="/twice", public=True)
    async def twice(self, cart: CookieSession[Cart]) -> None:
        cart.clear()
        cart.save(Cart(items=[1]))
        cart.save(Cart(items=[2]))

    @command(path="/gone", public=True)
    async def gone(self, cart: CookieSession[Cart]) -> None:
        cart.save(Cart(items=[1]))
        cart.clear()

    @command(path="/fail", public=True)
    async def fail(self, cart: CookieSession[Cart]) -> None:
        cart.save(Cart(items=[1]))
        raise Forbidden("no")

    @command(path="/handled", public=True)
    async def handled(self, cart: CookieSession[Cart]) -> str:
        cart.save(Cart(items=[1]))
        raise LookupError("broken")

    @on_error(LookupError, status=409)
    async def recovered(self, error: LookupError) -> Seen:
        return Seen([0])

    @command(path="/created", public=True, success=Created())
    async def created(self, cart: CookieSession[Cart]) -> Seen:
        cart.save(Cart(items=[5]))
        return Seen([])

    @command(path="/reply", public=True)
    async def reply(self, cart: CookieSession[Cart]) -> Reply[Seen]:
        cart.save(Cart(items=[6]))
        return Reply(Seen([]), cookies=[SetCookie("theme", "dark")])

    @command(path="/redirect", public=True)
    async def redirect(self, cart: CookieSession[Cart]) -> Redirect:
        cart.save(Cart(items=[7]))
        return Redirect("/s/see")

    @raw("POST", "/raw", public=True)
    async def raw_write(self, request: Request, cart: CookieSession[Cart]) -> Reply[bytes]:
        cart.save(Cart(items=[8]))
        assert request.header("cookie") is None or "__Host-s-" not in request.header("cookie")
        try:
            request.cookie(CART)
        except RuntimeError:
            return Reply(b"hidden", media="text/plain", status=int(request.query_value("status") or 200))
        return Reply(b"shown", media="text/plain")

    @query(path="/write", public=True)
    async def write_in_query(self, cart: CookieSession[Cart]) -> str:
        said = []
        for act in (lambda: cart.save(Cart(items=[])), cart.clear):
            try:
                act()
            except RuntimeError as error:
                said.append(str(error))
        return " | ".join(said)

    @command(path="/wrong/{what}", public=True)
    async def wrong(self, what: str, cart: CookieSession[Cart]) -> str:
        value = {
            "class": Look(), "none": None, "rule": Cart(items=[1], note="x" * 9001),
            "items": Cart(items=list(range(1001))), "type": Cart(items=["a"]), "big": Cart(items=[1], note="x" * 5000),
        }[what]
        try:
            cart.save(value)
        except (TypeError, ValueError) as error:
            return " ".join([str(error), *getattr(error, "__notes__", [])])
        return "saved"

    @command(path="/fill/{size}", public=True)
    async def fill(self, size: int, cart: CookieSession[Cart]) -> int:
        cart.save(Cart(items=[size], note="x" * size))
        return size

    @command(path="/service/{item}", public=True)
    async def through_a_service(self, item: int, cart: CookieSession[Cart]) -> Seen:
        self.shelf.put(cart, item)
        return Seen(cart.data.items)

    @command(path="/both", public=True)
    async def both(self, look: CookieSession[Look], cart: CookieSession[Cart]) -> str:
        before = f"{look.data} {cart.data.items if cart.data else None} {cart!r}"
        look.save(Look(dark=True))
        return before

    @command(path="/plain", public=True)
    async def plain(self) -> str:
        return "ok"


def shop(extra: str = "", key: str = KEY) -> App:
    return App(Shop, config=config(extra, key))


class Browser:
    """Keeps the cookies as a browser does, and says where the page is."""

    def __init__(self, client, origin: str | None = None):
        self.client, self.jar = client, {}
        self.origin = origin or f"https://127.0.0.1:{client.port}"

    def send(self, method, path, body, headers) -> Answer:
        """As `Client.send`, but every `Set-Cookie` line stays: `set-cookie` joins them.
        A `str` body goes out as it is."""
        sent = {**self.client.headers, "origin": self.origin, **(headers or {})}
        if self.jar:
            sent["cookie"] = "; ".join(f"{name}={value}" for name, value in self.jar.items())
        connection = http.client.HTTPSConnection("127.0.0.1", self.client.port, context=_TLS, timeout=10)
        try:
            connection.request(method, path, body, sent)
            response = connection.getresponse()
            found = {name.lower(): value for name, value in response.getheaders()}
            lines = response.msg.get_all("set-cookie") or []
            if lines:
                found["set-cookie"] = "\n".join(lines)
            for line in lines:
                name, value = line.split(";")[0].split("=", 1)
                if "Max-Age=0" in line:
                    self.jar.pop(name, None)
                else:
                    self.jar[name] = value
            return Answer(response.status, found, response.read())
        finally:
            connection.close()

    async def call(self, method, path, body=None, headers=None) -> Answer:
        return await asyncio.to_thread(self.send, method, path, body, headers)


async def test_saved_read_and_cleared(serving):
    async with serving(shop()) as (client, _):
        browser = Browser(client)
        assert (await browser.call("GET", "/s/see")).json == {"items": None}
        first = await browser.call("POST", "/s/add/3")
        assert first.json == {"items": [3]}, first.text
        line = first.headers["set-cookie"]
        wanted = rf"{CART}=[A-Za-z0-9_-]+; Path=/; Max-Age=604800; Secure; HttpOnly; SameSite=Lax"
        assert re.fullmatch(wanted, line), line
        assert first.headers["cache-control"] == "private, no-store"
        assert (await browser.call("POST", "/s/add/4")).json == {"items": [3, 4]}
        read = await browser.call("GET", "/s/see")
        assert read.json == {"items": [3, 4]} and "set-cookie" not in read.headers
        assert read.headers["cache-control"] == "private, no-store"
        cleared = await browser.call("POST", "/s/clear")
        assert cleared.status in (200, 204) and "Max-Age=0" in cleared.headers["set-cookie"]
        assert browser.jar == {} and (await browser.call("GET", "/s/see")).json == {"items": None}
        # A route without the parameter says nothing of caches or cookies.
        plain = await browser.call("POST", "/s/plain")
        assert "cache-control" not in plain.headers and "set-cookie" not in plain.headers


async def test_every_fault_of_a_cookie_is_no_session(serving):
    async with serving(shop('same_site = "strict"\nage = "2h"\n')) as (client, _):
        browser = Browser(client)
        line = (await browser.call("POST", "/s/add/1")).headers["set-cookie"]
        assert line.endswith("Max-Age=7200; Secure; HttpOnly; SameSite=Strict"), line
        sealed = browser.jar[CART]
        middle = len(sealed) // 2
        forged = sealed[:middle] + ("A" if sealed[middle] != "A" else "B") + sealed[middle + 1:]
        for bad in [forged, sealed[:-4], "", "!!!", "a" * 5000, f"{sealed}; {CART}={sealed}", f'"{sealed}"']:
            found = await client.call("GET", "/s/see", headers={"cookie": f"{CART}={bad}"})
            assert (found.status, found.json) == (200, {"items": None}), (bad[:20], found.text)
        # Another name does not open it.
        found = await client.call(
            "POST", "/s/both", headers={"cookie": f"__Host-s-look={sealed}", "origin": browser.origin}
        )
        assert found.json == "None None CookieSession(__Host-s-cart)", found.text


async def test_the_previous_key_still_opens(serving):
    async with serving(shop()) as (client, _):
        browser = Browser(client)
        await browser.call("POST", "/s/add/1")
    for extra, key, wanted in [(f'previous_key = "{KEY}"\n', OTHER, [1]), ("", OTHER, None)]:
        async with serving(shop(extra, key)) as (client, _):
            found = await client.call("GET", "/s/see", headers={"cookie": f"{CART}={browser.jar[CART]}"})
            assert found.json == {"items": wanted}, found.text


async def test_a_class_that_changed_gives_none(serving):
    @dataclass
    class Cart:
        items: list[str]

    @unit(path="/s")
    class Later:
        @query(path="/see", public=True)
        async def see(self, cart: CookieSession[Cart]) -> bool:
            return cart.data is None

    @dataclass
    class Grown:
        items: list[int]
        theme: str = "light"
        note: str = ""

        def __post_init__(self):
            if self.items:
                raise ValueError("an old cart")

    Grown.__name__ = "Cart"

    @unit(path="/s")
    class Checked:
        @query(path="/see", public=True)
        async def see(self, cart: CookieSession[Grown]) -> bool:
            return cart.data is None

    async with serving(shop()) as (client, _):
        browser = Browser(client)
        await browser.call("POST", "/s/add/1")
    for later in (Later, Checked):
        async with serving(App(later, config=config())) as (client, _):
            found = await client.call("GET", "/s/see", headers={"cookie": f"{CART}={browser.jar[CART]}"})
            assert (found.status, found.json) == (200, True), found.text


async def test_only_a_success_writes_and_the_last_call_counts(serving):
    async with serving(shop()) as (client, _):
        browser = Browser(client)
        refused = await browser.call("POST", "/s/fail")
        assert refused.status == 403 and "set-cookie" not in refused.headers, refused.headers
        handled = await browser.call("POST", "/s/handled")
        assert (handled.status, handled.json) == (409, {"items": [0]}) and "set-cookie" not in handled.headers, handled.headers
        assert (await browser.call("POST", "/s/twice")).status < 300
        assert (await browser.call("GET", "/s/see")).json == {"items": [2]}
        assert "Max-Age=0" in (await browser.call("POST", "/s/gone")).headers["set-cookie"]
        for path, status, items in [("/s/created", 201, [5]), ("/s/reply", 200, [6]), ("/s/redirect", 303, [7])]:
            found = await browser.call("POST", path)
            assert found.status == status and CART in found.headers["set-cookie"], (path, found.status, found.text)
            assert (await browser.call("GET", "/s/see")).json == {"items": items}, path
        both = await browser.call("POST", "/s/reply")
        assert "theme=dark" in both.headers["set-cookie"] and CART in both.headers["set-cookie"]
        written = await browser.call("POST", "/s/raw", "")
        assert written.body == b"hidden" and CART in written.headers["set-cookie"], written.text
        assert (await browser.call("GET", "/s/see")).json == {"items": [8]}
        failed = await browser.call("POST", "/s/raw?status=404", "")
        assert failed.status == 404 and "set-cookie" not in failed.headers
        through = await browser.call("POST", "/s/service/9")
        assert through.json == {"items": [8, 9]} and CART in through.headers["set-cookie"], through.text


async def test_save_checks_what_it_takes(serving):
    async with serving(shop()) as (client, _):
        browser = Browser(client)
        for what, words in [
            ("class", "saves a Cart, not a Look"), ("none", "not a NoneType"), ("rule", "note"),
            ("items", "items"), ("big", "bytes, and may have 4096"),
        ]:
            found = await browser.call("POST", f"/s/wrong/{what}")
            assert words in found.json and "set-cookie" not in found.headers, (what, found.text)
        # A value that breaks its type is never sent.
        found = await browser.call("POST", "/s/wrong/type")
        assert "set-cookie" not in found.headers, found.text
        said = (await browser.call("GET", "/s/write")).json
        assert said.count("a GET or a @query only reads") == 2, said


async def test_a_session_that_the_client_filled_is_refused_and_keeps_what_it_had(serving):
    async with serving(shop()) as (client, _):
        browser = Browser(client)
        assert (await browser.call("POST", "/s/fill/10")).status == 200
        full = await browser.call("POST", "/s/fill/5000")
        assert full.status == 422, full.text
        assert full.json == {"error": {"code": "E_SESSION_FULL", "message": "the session is full"}}
        assert "set-cookie" not in full.headers, full.headers
        assert (await browser.call("GET", "/s/see")).json == {"items": [10]}


async def test_a_write_with_the_cookie_needs_a_website_that_may(serving):
    async with serving(shop('[cors]\norigins = ["https://app.example"]\n')) as (client, _):
        browser = Browser(client)
        await browser.call("POST", "/s/add/1")
        sent = {"cookie": f"{CART}={browser.jar[CART]}"}
        for origin in ["https://evil.example", "null", None]:
            headers = {**sent, **({"origin": origin} if origin else {})}
            for path in ["/s/add/2", "/s/raw"]:
                assert (await client.call("POST", path, b"", headers)).status == 403, (origin, path)
            # A read stays open, and so does a route that cannot see the cookie.
            assert (await client.call("GET", "/s/see", headers=headers)).status == 200
            assert (await client.call("POST", "/s/plain", headers=headers)).status == 200
        for origin in ["https://app.example", browser.origin]:
            assert (await client.call("POST", "/s/add/2", headers={**sent, "origin": origin})).status == 200
        # A browser sends no SameSite cookie with the form of another website. Its answer would replace the cookie.
        for origin in ["https://evil.example", "null"]:
            reply = await client.call("POST", "/s/add/2", headers={"origin": origin})
            assert reply.status == 403 and "set-cookie" not in str(reply.headers).lower(), origin
        assert (await client.call("POST", "/s/add/2")).status == 200  # a script: no website, no cookie


async def test_logging_in_loses_nothing(serving):
    @unit(path="/l")
    class Login:
        @command(path="/open/{item}", public=True)
        async def put_open(self, item: int, cart: CookieSession[Cart]) -> Seen:
            now = cart.data or Cart(items=[])
            cart.save(Cart(items=[*now.items, item]))
            return Seen(cart.data.items)

        @command(path="/closed/{item}")
        async def put_closed(self, item: int, caller: Caller, cart: CookieSession[Cart]) -> Seen:
            now = cart.data or Cart(items=[])
            cart.save(Cart(items=[*now.items, item]))
            return Seen(cart.data.items)

    app = App(Login, config=config(), tokens={"ann": Caller(tenant="t", user_id="ann")})
    async with serving(app) as (client, _):
        browser = Browser(client)
        ann = client.bearer("ann")
        await browser.call("POST", "/l/open/1")
        assert (await browser.call("POST", "/l/closed/2", headers=ann)).json == {"items": [1, 2]}
        assert (await browser.call("POST", "/l/open/3")).json == {"items": [1, 2, 3]}
        assert (await browser.call("POST", "/l/closed/4", headers=ann)).json == {"items": [1, 2, 3, 4]}


async def test_a_file_answer_keeps_the_cookie(serving, tmp_path):
    (tmp_path / "a.txt").write_bytes(b"hello")

    @unit(path="/f")
    class Files:
        @command(path="/get/{name}", public=True)
        async def get(self, name: str, cart: CookieSession[Cart]) -> File:
            cart.save(Cart(items=[1]))
            return File.at("docs", name)

    text = config(f'[answers]\nfolders = {{ docs = "{tmp_path.as_posix()}" }}\n')
    async with serving(App(Files, config=text)) as (client, _):
        found = await client.call("POST", "/f/get/a.txt")
        assert found.body == b"hello" and CART in found.headers["set-cookie"], (found.status, found.text)
        missing = await client.call("POST", "/f/get/b.txt")
        assert missing.status == 404 and "set-cookie" not in missing.headers, missing.headers


def test_other_methods_cannot_take_it():
    @unit(path="/x")
    class Caught:
        @command(path="/y", public=True)
        async def y(self) -> None: ...

        @on_error(LookupError, status=409)
        async def heard(self, error: LookupError, cart: CookieSession[Cart]) -> Seen: ...

    with pytest.raises(StartupError, match="CookieSession"):
        App(Caught, config=config())


type Basket = Annotated[Cart, "the basket"]


async def test_an_alias_and_a_generic_class_are_the_class(serving):
    @dataclass
    class Page[T]:
        first: T

    @unit(path="/a")
    class Aliased:
        @command(path="/y", public=True)
        async def y(self, cart: CookieSession[Basket], page: CookieSession[Page[int]]) -> int:
            cart.save(Cart(items=[*(cart.data.items if cart.data else []), 1]))
            page.save(Page(first=2))
            return len(cart.data.items)

    @unit(path="/b")
    class Plain:
        @query(path="/y", public=True)
        async def y(self, cart: CookieSession[Cart]) -> list[int]:
            return cart.data.items if cart.data else []

    async with serving(App(Aliased, Plain, config=config())) as (client, _):
        browser = Browser(client)
        assert (await browser.call("POST", "/a/y")).json == 1
        assert set(browser.jar) == {CART, "__Host-s-page"}
        assert (await browser.call("POST", "/a/y")).json == 2
        assert (await browser.call("GET", "/b/y")).json == [1, 1]


async def test_forms_wrappers_and_no_content(serving):
    @dataclass
    class New:
        item: int

    @unit(path="/w")
    class Shapes:
        @command(path="/form", public=True)
        async def form(self, new: Annotated[New, Form()], cart: CookieSession[Cart]) -> list[int]:
            cart.save(Cart(items=[*(cart.data.items if cart.data else []), new.item]))
            return cart.data.items

        @command(path="/none", public=True, success=NoContent())
        async def none(self, cart: CookieSession[Cart]) -> None:
            cart.save(Cart(items=[4]))

        @command(path="/wrapped", public=True, answer=Wrapped)
        async def wrapped(self, cart: CookieSession[Cart]) -> int:
            cart.save(Cart(items=[5]))
            return 1

        @raw("GET", "/raw-read", public=True)
        async def raw_read(self, cart: CookieSession[Cart]) -> Reply[bytes]:
            try:
                cart.clear()
            except RuntimeError:
                return Reply(str(cart.data.items).encode(), media="text/plain")
            return Reply(b"cleared", media="text/plain")

    async with serving(App(Shapes, config=config())) as (client, _):
        browser = Browser(client)
        kind = {"content-type": "application/x-www-form-urlencoded"}
        for item, wanted in [(1, [1]), (2, [1, 2])]:
            found = await browser.call("POST", "/w/form", f"item={item}", kind)
            assert found.json == wanted and CART in found.headers["set-cookie"], (found.status, found.text)
        assert found.headers["cache-control"] == "private, no-store"
        sent = {"cookie": f"{CART}={browser.jar[CART]}", "origin": "https://evil.example", **kind}
        assert (await client.call("POST", "/w/form", "item=3", sent)).status == 403
        assert (await browser.call("GET", "/w/raw-read")).text == "[1, 2]"
        empty = await browser.call("POST", "/w/none")
        assert empty.status == 204 and CART in empty.headers["set-cookie"], (empty.status, empty.headers)
        wrapped = await browser.call("POST", "/w/wrapped")
        assert wrapped.json["data"] == 1 and CART in wrapped.headers["set-cookie"], wrapped.text
        assert (await browser.call("GET", "/w/raw-read")).text == "[5]"


async def test_a_command_of_the_database_writes_the_cookie_after_its_commit(serving, tmp_path):
    if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
        pytest.skip("VECTOR2_TEST_ONLY_DB is not set")
    from vector2.db import Model, add, db, find, key

    class Line(Model, table="cookie_line"):
        id: int = key()
        text: str

    @unit(path="/d")
    class Lines:
        @db
        def put(self, text: str) -> Line:
            return add(Line(text=text))

        @db
        def held(self) -> list[Line]:
            return find(Line, order=Line.id, limit=100)

        @command(path="/{text}", public=True)
        async def write(self, text: str, cart: CookieSession[Cart]) -> int:
            await self.put(text)
            cart.save(Cart(items=[len(text)]))
            if text == "fail":
                raise Forbidden("no")
            return 1

        @query(path="/all", public=True)
        async def all(self) -> list[str]:
            return [line.text for line in await self.held()]

    text = config(
        f'[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/cookie.db"\n'
    )
    await make_tables(App(Lines, config=text), tmp_path)
    async with serving(App(Lines, config=text)) as (client, _):
        good = await client.call("POST", "/d/good")
        assert good.status == 200 and CART in good.headers["set-cookie"], good.text
        failed = await client.call("POST", "/d/fail")
        assert failed.status == 403 and "set-cookie" not in failed.headers, failed.headers
        assert (await client.call("GET", "/d/all")).json == ["good"]


ONLY = "stands only on a parameter"


def test_work_after_an_answer_cannot_take_it():
    @unit(path="/x")
    class Told:
        @command(path="/y", public=True)
        async def y(self) -> None: ...

        @on_success(y)
        async def told(self, answer: None, cart: CookieSession[Cart]) -> None: ...

    with pytest.raises(StartupError, match=ONLY):
        App(Told, config=config())


def test_a_job_cannot_take_it(tmp_path):
    if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
        pytest.skip("VECTOR2_TEST_ONLY_DB is not set")
    jobs = pytest.importorskip("vector2.jobs")

    @service
    class Later:
        @jobs.job
        async def work(self, cart: CookieSession[Cart]) -> None: ...

    @unit(path="/x")
    class Desk:
        later: Later

    text = f'{TCP}[modules]\nuse = ["db", "sqlite", "jobs"]\n[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/j.db"\n'
    with pytest.raises(StartupError, match=ONLY):
        App(Desk, provide=[Later], config=text)


def test_a_step_of_a_module_cannot_stand_with_it():
    payments = pytest.importorskip("vector2.payments")

    @unit(path="/x")
    class Paid:
        @payments.paid("0.01")
        @command(path="/y")
        async def y(self, cart: CookieSession[Cart]) -> None: ...

    with pytest.raises(StartupError, match="takes no CookieSession"):
        App(Paid, config=config('[modules]\nuse = ["payments"]\n'), tokens={"a": Caller("acme", "ann")})


def test_a_settings_class_of_the_same_section_is_refused():
    @settings("session")
    class Prefs:
        age: str = "1d"

    # The key is written nowhere here: the section is refused before it is asked for.

    @unit(path="/x")
    class Reads:
        prefs: Prefs

        @command(path="/y", public=True)
        async def y(self, cart: CookieSession[Cart]) -> None: ...

    with pytest.raises(StartupError, match=r"both read \[session\]"):
        App(Reads, config=TCP)


def refused(words: str, *units, extra: str = "", text: str | None = None) -> None:
    with pytest.raises(StartupError, match=words):
        App(*units, config=config(extra) if text is None else text)


def one(method, verb=command, path="/y", **options):
    words = {"public": True, **options}

    @unit(path="/x")
    class One:
        y = verb(path=path, **words)(method)

    return One


def test_what_cannot_keep_a_session_stops_the_start():
    async def takes(self, cart: CookieSession[Cart]) -> None: ...
    async def streams(self, cart: CookieSession[Cart]) -> AsyncIterator[int]:
        yield 1

    async def lives(self, cart: CookieSession[Cart], live: str = "") -> None: ...
    async def two(self, a: CookieSession[Cart], b: CookieSession[Cart]) -> None: ...
    async def maybe(self, cart: CookieSession[Cart] | None) -> None: ...
    async def listed(self, cart: CookieSession[list[int]]) -> None: ...
    async def number(self, cart: CookieSession[int]) -> None: ...
    async def bare(self, cart: CookieSession) -> None: ...
    async def default(self, cart: CookieSession[Cart] = None) -> None: ...

    refused("no answer that could set a cookie", one(streams, stream))
    with pytest.raises(StartupError, match="Session|cookie"):
        App(one(lives, session), config=config())
    refused("once=True keeps the answer", one(takes, once=True, public=False))
    refused("share=True", one(takes, query, share=True))
    refused("etag=True", one(takes, query, etag=True))
    refused("one CookieSession of each class", one(two))
    refused("stands only on a parameter", one(maybe))
    refused("takes one dataclass", one(listed))
    refused("takes one dataclass", one(number))
    refused("write CookieSession\\[TheClass\\]", one(bare))
    refused("takes no default", one(default))

    @dataclass
    class Hidden:
        password: Secret

    async def secret(self, held: CookieSession[Hidden]) -> None: ...
    refused("a Secret cannot be kept", one(secret))

    Same = make_dataclass("Cart", [("other", int, field(default=0))])

    async def other(self, cart: CookieSession[Same]) -> None: ...

    @unit(path="/x")
    class Named:
        a = command(path="/a", public=True)(takes)
        b = command(path="/b", public=True)(other)

    refused("both named __Host-s-cart", Named)

    five = [make_dataclass(f"Kind{n}", [("a", int, field(default=0))]) for n in range(5)]

    async def many(
        self, a: CookieSession[five[0]], b: CookieSession[five[1]], c: CookieSession[five[2]],
        d: CookieSession[five[3]], e: CookieSession[five[4]],
    ) -> None: ...

    refused("at most 4 classes", one(many))


def test_what_touches_the_cookie_or_its_settings_stops_the_start():
    async def takes(self, cart: CookieSession[Cart]) -> None: ...
    mine = one(takes)
    refused("vector2 secrets set session.key", mine, text=TCP)
    refused("at least 32 characters", mine, text=f'{TCP}[session]\nkey = "short"\n')
    refused("from \"1m\" to \"90d\"", mine, extra='age = "91d"\n')
    refused("cookie of the login and of a CookieSession", mine, extra=f'[security]\nsession_cookie = "{CART}"\n')
    refused("max_header_bytes", mine, extra="[limits]\nmax_header_bytes = 400\n")

    async def reads(self, theme: Annotated[str, Cookie(CART)] = "") -> None: ...
    refused("__Host-", one(reads, query))

    async def with_cart(self, cart: CookieSession[Cart]) -> Reply[str]: ...
    App(one(with_cart), config=config())
    # Without the parameter the section is nobody's.
    async def none(self) -> None: ...
    refused(r"\[session\], but nothing uses it", one(none))


async def test_set_cookie_cannot_write_the_session(serving):
    async def takes(self, cart: CookieSession[Cart]) -> Reply[str]:
        return Reply("x", cookies=[SetCookie("__Host-s-Cart", "forged")])

    async with serving(App(one(takes), config=config())) as (client, _):
        found = await client.call("POST", "/x/y")
        assert found.status == 500 and "set-cookie" not in found.headers, found.text


def run(folder, *words, text=None):
    return subprocess.run(
        [sys.executable, "-m", "vector2", *words], cwd=folder, capture_output=True, text=True, input=text, timeout=120,
    )


def stored(folder) -> None:
    for words, text in ((["init"], None), (["set", "session.key"], KEY)):
        done = run(folder, "secrets", *words, "--flavor", "dev", text=text)
        assert done.returncode == 0, done.stderr


async def test_the_test_client_uses_the_route_as_a_browser(tmp_path):
    testing = pytest.importorskip("vector2.testing")
    stored(tmp_path)
    app = file_app(tmp_path, f'{TCP}[modules]\nuse = ["testing"]\n[session]\n', Shop)
    async with testing.Client(app) as client:
        assert (await client.post("/s/add/1")).json == {"items": [1]}
        assert (await client.get("/s/see")).json == {"items": None}
        with pytest.raises(Exception, match="client.get or client.post"):
            await client.call(Shop.add, 1)


async def test_the_api_description_shows_no_input(serving):
    pytest.importorskip("vector2.openapi")
    app = App(Shop, config=config('[modules]\nuse = ["openapi"]\n'))
    async with serving(app) as (client, _):
        paths = (await client.call("GET", "/openapi.json")).json["paths"]
        assert not paths["/s/add/{item}"]["post"].get("requestBody")
        assert [one["name"] for one in paths["/s/add/{item}"]["post"]["parameters"]] == ["item"]
        assert not paths["/s/see"]["get"].get("parameters")


def test_the_command_line_reads_the_app(tmp_path):
    (tmp_path / "app.py").write_text(
        "from dataclasses import dataclass\n\nfrom vector2 import App, CookieSession, command, unit\n\n\n"
        "@dataclass\nclass Cart:\n    items: list[int]\n\n\n@unit(path='/s')\nclass Shop:\n"
        "    @command(path='/add', public=True)\n    async def add(self, cart: CookieSession[Cart]) -> None:\n"
        "        cart.save(Cart(items=[]))\n\n\napp = App(Shop)\n",
        encoding="utf-8",
    )
    (tmp_path / "vector.toml").write_text("[session]\n", encoding="utf-8")

    missing = run(tmp_path, "check")
    assert missing.returncode != 0 and "vector2 secrets set session.key" in missing.stdout + missing.stderr
    stored(tmp_path)
    for words in (["check"], ["config", "show"]):
        done = run(tmp_path, *words)
        assert done.returncode == 0 and KEY not in done.stdout + done.stderr, (words, done.stdout, done.stderr)


async def test_full_cookies_and_a_login_pass_over_every_protocol():
    if not shutil.which("curl"):
        pytest.skip("needs curl")
    kinds = [make_dataclass(f"Part{n}", [("text", str, field(default=""))]) for n in range(4)]

    @unit(path="/f")
    class Full:
        @command(path="/fill", public=True)
        async def fill(
            self, a: CookieSession[kinds[0]], b: CookieSession[kinds[1]], c: CookieSession[kinds[2]],
            d: CookieSession[kinds[3]],
        ) -> int:
            most = 0
            for kind, held in zip(kinds, (a, b, c, d)):
                for length in range(2048, 0, -1):
                    try:
                        held.save(kind(text="x" * length))
                    except ValueError:
                        continue
                    most = max(most, length)
                    break
            return most

        @command(path="/read", public=True)
        async def read(
            self, a: CookieSession[kinds[0]], b: CookieSession[kinds[1]], c: CookieSession[kinds[2]],
            d: CookieSession[kinds[3]],
        ) -> list[int]:
            return [len(held.data.text) if held.data else 0 for held in (a, b, c, d)]

    served = App(Full, config=config())
    async with served.serve(port=0) as server:
        url = f"https://localhost:{server.port}/f"
        login = f"__Host-access={'a' * 3000}; __Host-refresh={'r' * 120}"

        def curl(*words):
            done = subprocess.run(
                ["curl", "-sk", "-X", "POST", "-D", "-", "-w", "\n%{http_code}", *words],
                capture_output=True, text=True, timeout=30,
            )
            assert done.returncode == 0, done.stderr
            return done.stdout

        # The curl of Windows speaks HTTP/1.1 only; elsewhere all three are asked for.
        able = subprocess.run(["curl", "--version"], capture_output=True, text=True).stdout
        needs = {"--http1.1": "http", "--http2": "HTTP2", "--http3-only": "HTTP3"}
        for version in [way for way, word in needs.items() if os.name != "nt" or word in able]:
            filled = await asyncio.to_thread(curl, version, f"{url}/fill")
            lines = re.findall(r"(?im)^set-cookie: (.*?)\r?$", filled)
            assert len(lines) == 4 and all(1900 < len(line) <= 2048 for line in lines), [len(x) for x in lines]
            sent = "; ".join(line.split(";")[0] for line in lines)
            said = await asyncio.to_thread(
                curl, version, "-H", f"cookie: {sent}; {login}", "-H", f"origin: https://localhost:{server.port}",
                "-H", "sec-fetch-site: same-origin", f"{url}/read",
            )
            body = said.split("\r\n\r\n")[-1] if "\r\n\r\n" in said else said.split("\n\n")[-1]
            text, status = body.rsplit("\n", 1)
            assert status == "200" and min(json.loads(text)) > 1000, (version, said[-300:])


@unit(path="/back")
class Back:
    """Methods that give back what keeps the data, not what they promise."""

    @command(path="/shape", public=True)
    async def shape(self, cart: CookieSession[Cart]) -> Seen:
        return cart

    @command(path="/text", public=True)
    async def text(self, cart: CookieSession[Cart]) -> str:
        return cart

    @command(path="/nothing", public=True)
    async def nothing(self, cart: CookieSession[Cart]) -> None:
        cart.save(Cart(items=[1]))
        return cart


async def test_a_session_given_back_as_the_answer_is_said_to_the_developer(serving, caplog):
    async with serving(App(Back, config=config())) as (client, _):
        for name in ("shape", "text", "nothing"):
            caplog.clear()
            found = await client.call("POST", f"/back/{name}")
            assert found.status == 500 and "set-cookie" not in found.headers, (name, found.text)
            assert "CookieSession" not in found.text, found.text
            said = "".join(f"{one.getMessage()} {one.exc_info[1] if one.exc_info else ''}" for one in caplog.records)
            assert f"Back.{name} failed" in said and "returned its CookieSession" in said, said
