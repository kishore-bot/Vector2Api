"""Forms and files that come in, and what a stranger can try with them."""

import asyncio
import os
import socket
import sys
from dataclasses import dataclass, field
from enum import Enum
from typing import Annotated

import pytest

from conftest import TCP, _TLS, file_app
from vector2 import (
    App, Cookie, Form, Header, Html, Json, MaxLen, MaxSize, MinLen, Range, Types, Upload, command, on_error, query, unit,
)
from vector2.errors import Invalid, StartupError, VectorError

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="large files of forms need Linux")

PNG = b"\x89PNG\r\n\x1a\n" + bytes(range(256)) * 8
ZIP = b"PK\x03\x04" + b"z" * 100
CALLS: list[str] = []


class Kind(Enum):
    WORK = "work"
    HOME = "home"


@dataclass
class NewTask:
    title: Annotated[str, MinLen(1), MaxLen(20)]
    count: Annotated[int, Range(1, 9)] = 1
    done: bool = False
    kind: Kind | None = None
    tags: Annotated[list[str], MaxLen(3)] = field(default_factory=list)


@dataclass
class NewPhoto:
    title: str
    photo: Annotated[Upload, MaxSize("2 MB"), Types("image/png")]
    extra: Annotated[list[Upload], MaxSize("1 KB"), MaxLen(2)] = field(default_factory=list)
    cover: Upload | None = None

    def __post_init__(self) -> None:
        if self.title == "no":
            raise ValueError("this title is taken")


@dataclass
class Seen:
    text: str


@unit(path="/f")
class Forms:
    @command(path="/task", public=True)
    async def task(self, new: Annotated[NewTask, Form()]) -> Seen:
        CALLS.append("task")
        return Seen(f"{new.title}|{new.count}|{new.done}|{new.kind}|{','.join(new.tags)}")

    @command(path="/photo", public=True)
    async def photo(self, new: Annotated[NewPhoto, Form()]) -> Seen:
        CALLS.append("photo")
        data = await new.photo.read()
        pieces = b"".join([piece async for piece in new.photo.pieces()])
        assert data == pieces and len(data) == new.photo.size
        extra = ";".join(f"{one.filename}:{one.size}:{one.content_type}" for one in new.extra)
        where = "memory" if type(new.photo.open()).__name__ == "BytesIO" else "disk"
        cover = new.cover.filename if new.cover else None
        return Seen(
            f"{new.title}|{new.photo.filename}|{new.photo.claimed_type}|{new.photo.content_type}|{new.photo.size}"
            f"|{sum(data) % 1000}|{extra}|{cover}|{where}"
        )


def part(name, value, filename=None, kind=None) -> bytes:
    head = f'Content-Disposition: form-data; name="{name}"'
    if filename is not None:
        head += f'; filename="{filename}"'
    if kind:
        head += f"\r\nContent-Type: {kind}"
    value = value.encode() if isinstance(value, str) else value
    return b"--B\r\n" + head.encode() + b"\r\n\r\n" + value + b"\r\n"


def form(*parts) -> bytes:
    return b"".join(parts) + b"--B--\r\n"


MULTI = {"content-type": "multipart/form-data; boundary=B"}
URL = {"content-type": "application/x-www-form-urlencoded"}


def _problems(reply):
    return [(one["in"], one["field"], one["rule"]) for one in reply.json["error"]["fields"]]


def _spooled() -> int:
    """The temporary files of forms that this process holds open."""
    found = 0
    for name in os.listdir("/proc/self/fd"):
        try:
            found += "v2-form-" in os.readlink(f"/proc/self/fd/{name}")
        except OSError:
            pass
    return found


async def test_a_form_in_both_encodings_keeps_the_rules_of_its_class(serving):
    async with serving(App(Forms, config=TCP)) as (client, _):
        sent = "title=tea+%26+milk&count=3&done=true&kind=home&tags=a&tags=b"
        for body, headers in [
            (sent, URL),
            (form(part("title", "tea & milk"), part("count", "3"), part("done", "true"), part("kind", "home"),
                  part("tags", "a"), part("tags", "b")), MULTI),
        ]:
            reply = await client.call("POST", "/f/task", body, headers)
            assert (reply.status, reply.json) == (200, {"text": "tea & milk|3|True|Kind.HOME|a,b"})
        assert (await client.call("POST", "/f/task", "title=a", URL)).json == {"text": "a|1|False|None|"}
        reply = await client.call("POST", "/f/task", "count=99&done=maybe&x=1&tags=1&tags=2&tags=3&tags=4", URL)
        assert reply.status == 422 and _problems(reply) == [
            ("form", "count", "max"), ("form", "done", "type"), ("form", "x", "unknown"),
            ("form", "tags", "max_items"), ("form", "title", "required"),
        ], reply.text
        twice = await client.call("POST", "/f/task", "title=a&title=b", URL)
        assert _problems(twice) == [("form", "title", "duplicate")]
        for body, headers, status in [
            ({"title": "a"}, {}, 415),
            ("title=a", {"content-type": "text/plain"}, 415),
            ("title=%ff", URL, 400),
            ("title", URL, 400),
            (form(part("title", "a")), {"content-type": "multipart/form-data"}, 400),
            (form(part("title", "a", filename="t.txt")), MULTI, 422),
            (form(part("title", b"\xff")), MULTI, 422),
        ]:
            reply = await client.call("POST", "/f/task", body, headers)
            assert reply.status == status, (body, reply.text)


async def test_files_small_and_large_and_their_types(serving):
    big = PNG + b"a" * 700_000
    async with serving(App(Forms, config=TCP)) as (client, _):
        for data, where in [(PNG, "memory"), (big, "disk")]:
            body = form(
                part("title", "t"), part("photo", data, "../../etc/pass wd.png", "text/html"),
                part("extra", b"one", "a.txt"), part("extra", b"%PDF-1", "b.pdf"),
                part("cover", b"", ""),
            )
            reply = await client.call("POST", "/f/photo", body, MULTI)
            assert reply.json == {
                "text": f"t|../../etc/pass wd.png|text/html|image/png|{len(data)}|{sum(data) % 1000}"
                        f"|a.txt:3:None;b.pdf:6:application/pdf|None|{where}"
            }, reply.text
        assert _spooled() == 0
        for parts, problems in [
            ([part("photo", ZIP, "a.png", "image/png")], [("form", "photo", "type")]),
            ([part("photo", b"", "a.png")], [("form", "photo", "type")]),
            ([part("photo", "text")], [("form", "photo", "type")]),
            ([part("photo", PNG + b"a" * (2 << 20), "a.png")], [("form", "photo", "max_bytes")]),
            ([part("photo", PNG, "a"), part("extra", b"a" * 1025, "b")], [("form", "extra", "max_bytes")]),
            ([part("photo", PNG, "a"), *[part("extra", b"a", "b")] * 3], [("form", "extra", "max_items")]),
            ([part("photo", PNG, "a"), part("photo", PNG, "a")], [("form", "photo", "duplicate")]),
        ]:
            reply = await client.call("POST", "/f/photo", form(part("title", "t"), *parts), MULTI)
            assert reply.status == 422 and _problems(reply)[: len(problems)] == problems, reply.text
        checked = await client.call("POST", "/f/photo", form(part("title", "no"), part("photo", PNG, "a")), MULTI)
        assert (checked.status, _problems(checked)) == (422, [("form", "", "check")]), checked.text
        assert _spooled() == 0


async def test_bodies_that_try_to_hurt(serving):
    async with serving(App(Forms, config=TCP)) as (client, _):
        CALLS.clear()
        for body, status in [
            # A part without an end, and no end of the form.
            (b'--B\r\nContent-Disposition: form-data; name="title"\r\n\r\nabc', 400),
            (part("title", "a"), 400),
            (b"junk before\r\n" + form(part("title", "a")), 400),
            # A NUL and a line break in a name.
            (form(part("title\0", "a")), 400),
            (form(part('title\r\nX-Evil: 1', "a")), 400),
            (b"--B\r\n" + b"X: " + b"y" * 20_000 + b"\r\n\r\na\r\n--B--", 400),
            (form(part("n" * 300, "a")), 400),
            (form(*[part("tags", "a")] * 10_000), 413),
            ("&".join(["tags=a"] * 1001), 400),
        ]:
            headers = URL if isinstance(body, str) else MULTI
            try:
                reply = await client.call("POST", "/f/task", body, headers)
            except (BrokenPipeError, ConnectionResetError):
                # The server answered and closed before the whole body was out.
                continue
            assert reply.status == status, (body[:80], reply.text)
        # More text than [limits] max_body_bytes, and a body over the total of the route.
        for body, headers in [("title=" + "a" * (2 << 20), URL), (form(part("title", "a" * (2 << 20))), MULTI)]:
            try:
                assert (await client.call("POST", "/f/task", body, headers)).status == 413
            except (BrokenPipeError, ConnectionResetError):
                pass
        assert CALLS == []


def _raw(port: int, head: str, body: bytes, wait: bool = True) -> bytes:
    with socket.create_connection(("127.0.0.1", port), timeout=10) as plain:
        with _TLS.wrap_socket(plain, server_hostname="localhost") as link:
            link.sendall(f"POST /f/photo HTTP/1.1\r\nHost: localhost\r\n{head}Connection: close\r\n\r\n".encode() + body)
            if not wait:
                return b""
            found = b""
            while piece := link.recv(65536):
                found += piece
            return found


async def test_lengths_that_lie_a_slow_client_and_one_that_leaves(serving):
    config = TCP + '[limits]\nrequest_deadline = 1\n'
    kind = "Content-Type: multipart/form-data; boundary=B\r\n"
    body = form(part("title", "t"), part("photo", PNG, "a.png"))
    async with serving(App(Forms, config=config)) as (client, server):
        CALLS.clear()
        send = lambda *args: asyncio.to_thread(_raw, server.port, *args)
        twice = f"{kind}Content-Length: {len(body)}\r\nContent-Length: {len(body) - 5}\r\n"
        assert (await send(twice, body)).startswith(b"HTTP/1.1 400")
        # Less than the whole form is what the length says: the form has no end.
        assert (await send(f"{kind}Content-Length: {len(body) - 20}\r\n", body)).startswith(b"HTTP/1.1 400")
        # Said to be far larger than the route takes.
        assert (await send(f"{kind}Content-Length: {1 << 30}\r\n", body[:100])).startswith(b"HTTP/1.1 413")
        # Sends a part and then nothing.
        assert (await send(f"{kind}Content-Length: 5000\r\n", body[:100])).startswith(b"HTTP/1.1 408")
        # Leaves in the middle of a large file, which is on disk by then.
        large = form(part("title", "t"), part("photo", PNG + b"a" * 900_000, "a.png"))
        head = f"POST /f/photo HTTP/1.1\r\nHost: localhost\r\n{kind}Content-Length: {len(large)}\r\n\r\n"
        _, writer = await asyncio.open_connection("127.0.0.1", server.port, ssl=_TLS)
        writer.write(head.encode() + large[:600_000])
        await writer.drain()
        for _ in range(100):
            if _spooled() > 0:
                break
            await asyncio.sleep(0.005)
        assert _spooled() == 1
        writer.close()
        for _ in range(200):
            await asyncio.sleep(0.02)
            if _spooled() == 0:
                break
        assert _spooled() == 0
        assert CALLS == []
        assert (await client.call("POST", "/f/photo", body, MULTI)).status == 200


async def test_another_website_cannot_send_a_form_with_the_cookie(serving):
    config = TCP + '[security]\nsession_cookie = "__Host-s"\n[cors]\norigins = ["https://app.example"]\n'
    async with serving(App(Forms, config=config)) as (client, server):
        own = f"https://127.0.0.1:{server.port}"
        bodies = [("title=a", URL), (form(part("title", "a")), MULTI)]
        CALLS.clear()
        for body, headers in bodies:
            for origin in ["https://evil.example", "null", None, "https://app.example.evil.example"]:
                sent = {**headers, "cookie": "__Host-s=1", **({"origin": origin} if origin else {})}
                assert (await client.call("POST", "/f/task", body, sent)).status == 403, origin
        assert CALLS == []
        for body, headers in bodies:
            for origin in [own, "https://app.example"]:
                sent = {**headers, "cookie": "__Host-s=1", "origin": origin}
                assert (await client.call("POST", "/f/task", body, sent)).status == 200, origin
        assert len(CALLS) == 4


async def test_a_form_needs_a_caller_before_it_is_read(serving):
    @unit(path="/p")
    class Closed:
        @command(path="/task", allow="x")
        async def task(self, new: Annotated[NewTask, Form()]) -> Seen:
            raise AssertionError("never")

    from vector2 import Caller

    app = App(Closed, config=TCP, tokens={"t": Caller("a", "u", ["y"])})
    async with serving(app) as (client, _):
        assert (await client.call("POST", "/p/task", "title=a", URL)).status == 401
        wrong = {**URL, "authorization": "Bearer nothing"}
        assert (await client.call("POST", "/p/task", "title=a", wrong)).status == 401
        lacking = {**URL, **client.bearer("t")}
        assert (await client.call("POST", "/p/task", "title=a", lacking)).status == 403


async def test_on_error_words_the_refusal_of_a_form(serving):
    @dataclass
    class Told:
        fields: int

    @unit(path="/e")
    class Worded:
        @command(path="/task", public=True)
        async def task(self, new: Annotated[NewTask, Form()]) -> Seen:
            return Seen("ok")

        @on_error(Invalid, status=422)
        async def told(self, error: Invalid) -> Told:
            return Told(len(error.fields))

    async with serving(App(Worded, config=TCP)) as (client, _):
        reply = await client.call("POST", "/e/task", "count=0", URL)
        assert reply.json == {"fields": 2}, reply.text


async def test_the_api_description_has_the_form(serving):
    async with serving(App(Forms, config=TCP + '[modules]\nuse = ["openapi"]\n')) as (client, _):
        paths = (await client.call("GET", "/openapi.json")).json["paths"]
        task = paths["/f/task"]["post"]["requestBody"]["content"]
        assert list(task) == ["application/x-www-form-urlencoded", "multipart/form-data"]
        schema = task["multipart/form-data"]["schema"]
        assert schema["required"] == ["title"] and schema["properties"]["count"]["maximum"] == 9
        photo = paths["/f/photo"]["post"]["requestBody"]["content"]
        assert list(photo) == ["multipart/form-data"]
        assert photo["multipart/form-data"]["schema"]["properties"]["photo"]["format"] == "binary"


@dataclass
class Nested:
    one: NewTask


@dataclass
class Svg:
    one: Annotated[Upload, Types("image/svg+xml")]


@pytest.mark.parametrize("case", ["query", "once", "two", "nested", "type"])
def test_forms_that_stop_the_start(case):
    form_class = {"nested": Nested, "type": Svg}.get(case, NewTask)

    async def method(self, new: Annotated[form_class, Form()], more: NewTask = None) -> None:
        pass

    async def one(self, new: Annotated[form_class, Form()]) -> None:
        pass

    taken = method if case == "two" else one
    mark = {
        "query": query(path="/a", public=True),
        "once": command(path="/a", allow="x", once=True),
    }.get(case, command(path="/a", public=True))
    bad = unit(path="/b")(type("Bad", (), {"method": mark(taken)}))
    with pytest.raises(StartupError):
        App(bad, config=TCP, tokens={} if case != "once" else None)



async def test_the_test_client_sends_forms_and_files(tmp_path):
    from vector2.testing import Client

    app = file_app(tmp_path, TCP + '[modules]\nuse = ["testing"]\n', Forms)
    async with Client(app) as client:
        reply = await client.post("/f/task", form={"title": "a b&c", "tags": ["x", "y"]})
        assert (reply.status, reply.json) == (200, {"text": "a b&c|1|False|None|x,y"}), reply.body
        photo = ("c.png", PNG + b"a" * 400_000)
        reply = await client.post("/f/photo", form={"title": "t"}, files={"photo": photo})
        assert reply.status == 200 and reply.json["text"].endswith("|disk"), reply.body
        reply = await client.post("/f/photo", form={"title": "t"}, files={"photo": ("z.png", ZIP)})
        assert reply.status == 422
        with pytest.raises(VectorError, match="takes a form"):
            await client.call(Forms.task)


async def test_an_upload_goes_to_storage(serving, tmp_path, monkeypatch):
    from vector2 import Caller
    from vector2.storage import Storage

    @unit(path="/s")
    class Keeps:
        files: Storage

        @command(path="/keep", allow="x")
        async def keep(self, new: Annotated[NewPhoto, Form()]) -> Seen:
            ref = await new.photo.save(self.files, "photos/1.png")
            return Seen(f"{ref.path}:{await self.files.size(ref)}")

    monkeypatch.chdir(tmp_path)
    config = TCP + '[modules]\nuse = ["local"]\n[storage]\nkind = "local"\n'
    app = App(Keeps, config=config, tokens={"a": Caller("one", "ann", ["x"])})
    large = PNG + b"a" * 600_000
    async with serving(app) as (client, _):
        body = form(part("title", "t"), part("photo", large, "../../x.png"))
        reply = await client.call("POST", "/s/keep", body, {**MULTI, **client.bearer("a")})
        assert reply.json == {"text": f"photos/1.png:{len(large)}"}, reply.text


async def test_more_saves_than_run_at_once_all_end_while_the_file_is_read(serving, tmp_path, monkeypatch):
    from vector2 import Caller
    from vector2.storage import Storage

    @unit(path="/s")
    class Keeps:
        files: Storage

        @command(path="/keep", allow="x")
        async def keep(self, new: Annotated[NewPhoto, Form()]) -> Seen:
            # A save that is given up leaves: it takes no place from the others.
            saves = [asyncio.ensure_future(new.photo.save(self.files, f"photos/{n}.png")) for n in range(40)]
            left = asyncio.ensure_future(new.photo.save(self.files, "photos/left.png"))
            # They all start: 8 run, the rest waits, and the last one is given up there.
            await asyncio.sleep(0)
            left.cancel()
            read, *refs = await asyncio.gather(new.photo.read(), *saves)
            sizes = {await self.files.size(ref) for ref in refs}
            there = [one.path for one in await self.files.list_files("photos")]
            assert "photos/left.png" not in there, there
            return Seen(f"{len(read)}:{len(refs)}:{sizes}")

    monkeypatch.chdir(tmp_path)
    config = TCP + '[modules]\nuse = ["local"]\n[storage]\nkind = "local"\n'
    app = App(Keeps, config=config, tokens={"a": Caller("one", "ann", ["x"])})
    large = PNG + b"a" * 600_000
    async with serving(app) as (client, _):
        body = form(part("title", "t"), part("photo", large, "a.png"))
        reply = await client.call("POST", "/s/keep", body, {**MULTI, **client.bearer("a")})
        assert (reply.status, reply.json) == (200, {"text": f"{len(large)}:40:{{{len(large)}}}"}), reply.text


@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_WHO"), reason="needs the fixture module who")
async def test_another_website_cannot_send_a_form_with_the_login_cookie(serving):
    from vector2 import Caller

    @unit(path="/l")
    class Closed:
        @command(path="/task")
        async def task(self, new: Annotated[NewTask, Form()], caller: Caller) -> Seen:
            CALLS.append(caller.user_id)
            return Seen(new.title)

    own = "https://api.example"
    config = TCP + f'[modules]\nuse = ["who"]\n[cors]\norigins = ["{own}"]\n'
    async with serving(App(Closed, config=config)) as (client, _):
        cookie = {"cookie": "__Host-access=who.ann"}
        CALLS.clear()
        for body, headers in [("title=a", URL), (form(part("title", "a")), MULTI)]:
            for origin in ["https://evil.example", "null", None, "https://api.example.evil.example"]:
                sent = {**headers, **cookie, **({"origin": origin} if origin else {})}
                assert (await client.call("POST", "/l/task", body, sent)).status == 403, origin
            assert CALLS == []
            sent = {**headers, **cookie, "origin": own}
            assert (await client.call("POST", "/l/task", body, sent)).status == 200
            assert CALLS == ["ann"]
            CALLS.clear()


async def test_a_save_that_the_storage_refuses_says_so_and_keeps_nothing(serving, tmp_path, monkeypatch):
    from vector2 import Caller
    from vector2.storage import Storage

    @unit(path="/s")
    class Keeps:
        files: Storage

        @command(path="/keep", allow="x")
        async def keep(self, new: Annotated[NewPhoto, Form()]) -> Seen:
            await new.photo.save(self.files, "photos/big.png")
            return Seen("kept")

        @query(path="/there", allow="x")
        async def there(self) -> Seen:
            return Seen(",".join([one.path for one in await self.files.list_files("")]))

    monkeypatch.chdir(tmp_path)
    config = TCP + '[modules]\nuse = ["local"]\n[storage]\nkind = "local"\nmax_size = 100000\n'
    app = App(Keeps, config=config, tokens={"a": Caller("one", "ann", ["x"])})
    async with serving(app) as (client, _):
        body = form(part("title", "t"), part("photo", PNG + b"a" * 600_000, "a.png"))
        reply = await client.call("POST", "/s/keep", body, {**MULTI, **client.bearer("a")})
        assert (reply.status, reply.error) == (413, "E_TOO_LARGE"), reply.text
        assert (await client.call("GET", "/s/there", headers=client.bearer("a"))).json == {"text": ""}


async def test_a_tool_that_takes_a_form_says_why_it_cannot(serving):
    from vector2 import Caller

    @unit(path="/m")
    class Tools:
        @command(path="/form", allow="x")
        async def take(self, new: Annotated[NewTask, Form()]) -> Seen:
            raise AssertionError("never")

        @command(path="/page", allow="x")
        async def page(self) -> Html:
            raise AssertionError("never")

    config = TCP + '[modules]\nuse = ["mcp"]\n[mcp]\nwrites = ["Tools.take", "Tools.page"]\n'
    app = App(Tools, config=config, tokens={"a": Caller("one", "ann", ["x"])})
    meta = {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }
    async with serving(app) as (client, _):
        for name, why in [("Tools.take", "takes a form"), ("Tools.page", "cannot be a tool")]:
            sent = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": {}, "_meta": meta}}
            headers = {**client.bearer("a"), "accept": "application/json, text/event-stream",
                       "mcp-protocol-version": "2026-07-28", "mcp-method": "tools/call", "mcp-name": name}
            reply = await client.call("POST", "/mcp", sent, headers)
            assert reply.status == 200 and why in reply.text and '"isError":true' in reply.text, reply.text


@dataclass
class Named:
    first_name: str
    the_file: Annotated[Upload, MaxSize("1 KB"), Json("a-file")]


@dataclass
class NamedOut:
    first_name: str
    shop: str
    theme: str


@unit(path="/named", json_names="camel")
class NamedForms:
    @command(path="/", public=True)
    async def add(
        self, new: Annotated[Named, Form()], shop: Annotated[str, Header("X-Shop")],
        theme: Annotated[str, Cookie()] = "light",
    ) -> NamedOut:
        return NamedOut(new.first_name + new.the_file.filename, shop, theme)


async def test_a_form_has_the_names_of_json_and_takes_headers(tmp_path):
    from vector2.testing import Client

    app = file_app(tmp_path, TCP + '[modules]\nuse = ["testing"]\n', NamedForms)
    async with Client(app) as client:
        sent = {"headers": {"X-Shop": "tea"}, "cookies": {"theme": "dark"}}
        reply = await client.post("/named", form={"firstName": "Ann"}, files={"a-file": ("x.txt", b"hi")}, **sent)
        assert reply.json == {"firstName": "Annx.txt", "shop": "tea", "theme": "dark"}
        reply = await client.post("/named", form={"first_name": "Ann"}, files={"the_file": ("x.txt", b"hi")}, **sent)
        assert reply.status == 422
        fields = {(one["in"], one["field"], one["rule"]) for one in reply.json["error"]["fields"]}
        assert {("form", "firstName", "required"), ("form", "first_name", "unknown")} <= fields
        assert ("form", "a-file", "required") in fields


def test_a_form_field_cannot_be_a_header():
    @dataclass
    class Wrong:
        shop: Annotated[str, Header("X-Shop")]

    @unit(path="/w")
    class Way:
        @command(path="/", public=True)
        async def add(self, new: Annotated[Wrong, Form()]) -> Seen:
            return Seen("")

    with pytest.raises(StartupError, match="not on a field"):
        App(Way)
