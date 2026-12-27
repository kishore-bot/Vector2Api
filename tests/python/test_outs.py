"""Answers that are not JSON: `Html`, `Text`, bytes with `Media`, `Redirect`,
`File` and `Reply`, and the ways a stranger could misuse them."""

import asyncio
import sys
from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import TCP, file_app
from vector2 import (
    App, Created, File, Header, Html, Media, NotFound, Ok, Redirect, Reply, SetCookie, Text, Wrapped, command, query, unit,
)
from vector2.errors import StartupError

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="files are opened with openat2 of Linux")

BIG = bytes(range(256)) * 5000


@dataclass
class Task:
    id: int
    title: str
    secret: str = "never"


@dataclass
class TaskOut:
    id: int
    title: str


@unit(path="/o")
class Outs:
    @query(path="/html", public=True)
    async def page(self) -> Html:
        return Html("<p>hi</p>")

    @query(path="/text", public=True)
    async def words(self) -> Text:
        return Text("<p>é</p>")

    @query(path="/png", public=True)
    async def png(self) -> Annotated[bytes, Media("image/png")]:
        return b"\x89PNG-data"

    @query(path="/json-bytes", public=True, answer=Wrapped)
    async def json_bytes(self) -> Annotated[bytes, Media("application/json")]:
        return b"[1]"

    @query(path="/go", public=True)
    async def go(self, to: str, status: int = 303) -> Redirect:
        return Redirect(to, status)

    @query(path="/task/{id}", public=True)
    async def either(self, id: int) -> TaskOut | Redirect:
        if id == 0:
            return Redirect("/o/html", 307)
        return Task(id, "tea")

    @command(path="/reply", public=True, success=Created("/o/task/{id}"), answer=Wrapped)
    async def reply(self) -> Reply[TaskOut]:
        return Reply(
            Task(7, "tea"),
            headers=[Header("X-Shop", "a")],
            cookies=[SetCookie("theme", "dark", max_age=60), SetCookie("seen", "1", http_only=False)],
        )

    @command(path="/accepted", public=True, success=Created("/x"))
    async def accepted(self) -> Reply[TaskOut]:
        return Reply(Task(1, "a"), status=202)

    @query(path="/bad-header", public=True)
    async def bad_header(self, name: str, value: str = "x") -> Reply[TaskOut]:
        return Reply(Task(1, "a"), headers=[Header(name, value)])

    @query(path="/bad-cookie", public=True)
    async def bad_cookie(self, name: str, value: str = "x") -> Reply[TaskOut]:
        return Reply(Task(1, "a"), cookies=[SetCookie(name, value)])

    @query(path="/file", public=True)
    async def file(self, path: str, inline: bool = False) -> File:
        return File.at("docs", path, inline=inline)

    @query(path="/no-folder", public=True)
    async def no_folder(self) -> File:
        return File.at("other", "a.txt")

    @query(path="/data", public=True)
    async def data(self, name: str, inline: bool = False) -> File:
        return File.of(b"0123456789", name, inline=inline)


def _folder(tmp_path):
    top = tmp_path / "top"
    docs = top / "docs"
    docs.mkdir(parents=True)
    (top / "secret.txt").write_text("secret")
    (docs / "a.txt").write_text("hello file")
    (docs / "big.bin").write_bytes(BIG)
    (docs / "page.html").write_text("<script>1</script>")
    (docs / ".env").write_text("secret")
    (docs / "out").symlink_to(top / "secret.txt")
    (docs / "up").symlink_to("..")
    return docs


def _config(docs):
    return TCP + f'[answers]\nredirects = ["https://pay.example.com"]\nfolders = {{ docs = "{docs}" }}\n'


async def test_html_text_and_media(serving, tmp_path):
    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        page = await client.call("GET", "/o/html")
        assert (page.status, page.headers["content-type"], page.text) == (200, "text/html; charset=utf-8", "<p>hi</p>")
        assert page.headers["x-content-type-options"] == "nosniff"
        words = await client.call("GET", "/o/text")
        assert (words.headers["content-type"], words.text) == ("text/plain; charset=utf-8", "<p>é</p>")
        png = await client.call("GET", "/o/png")
        assert (png.headers["content-type"], png.body) == ("image/png", b"\x89PNG-data")
        # A JSON type of bytes is not put into the wrapper.
        raw = await client.call("GET", "/o/json-bytes")
        assert raw.body == b"[1]"


async def test_redirects_stay_on_the_app_or_a_named_origin(serving, tmp_path):
    from urllib.parse import quote

    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        for to, status in [("/o/html", 303), ("https://pay.example.com/x?a=1", 307), ("/a?b=//evil.example", 308)]:
            found = await client.call("GET", f"/o/go?to={quote(to, safe='')}&status={status}")
            assert (found.status, found.headers["location"], found.body) == (status, to, b"")
        for bad in [
            "//evil.example", "/\\evil.example", "/\t/evil.example", "https://evil.example",
            "https://pay.example.com@evil.example", "https://pay.example.com.evil.example", "javascript:alert(1)",
            "/x\r\nSet-Cookie: a=b", "/x\0",
        ]:
            found = await client.call("GET", f"/o/go?to={quote(bad, safe='')}")
            assert found.status == 500 and "location" not in found.headers and "set-cookie" not in found.headers, bad
        assert (await client.call("GET", "/o/go?to=/x&status=200")).status == 500
        moved = await client.call("GET", "/o/task/0")
        assert (moved.status, moved.headers["location"]) == (307, "/o/html")
        # The other side of the union is the DTO, and only its fields.
        assert (await client.call("GET", "/o/task/4")).json == {"id": 4, "title": "tea"}


async def test_a_reply_brings_headers_cookies_and_a_status(serving, tmp_path):
    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        def send():
            # `Reply` of the helper keeps one value for each name; cookies come twice.
            conn = client.open("POST", "/o/reply")
            response = conn.getresponse()
            found = response.status, response.getheaders(), response.read()
            conn.close()
            return found

        status, headers, body = await asyncio.to_thread(send)
        assert status == 201
        found = {name.lower(): value for name, value in headers}
        assert found["location"] == "/o/task/7" and found["x-shop"] == "a"
        assert found["cache-control"] == "private, no-store"
        assert [value for name, value in headers if name.lower() == "set-cookie"] == [
            "theme=dark; Path=/; Max-Age=60; Secure; HttpOnly; SameSite=Lax",
            "seen=1; Path=/; Secure; SameSite=Lax",
        ]
        assert body == b'{"success":true,"message":"Created","data":{"id":7,"title":"tea"}}'
        accepted = await client.call("POST", "/o/accepted")
        assert (accepted.status, accepted.headers["location"], accepted.json) == (202, "/x", {"id": 1, "title": "a"})


async def test_a_reply_cannot_write_what_the_engine_owns(serving, tmp_path):
    from urllib.parse import quote

    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        assert (await client.call("GET", "/o/bad-header?name=X-Ok")).status == 200
        for name, value in [
            ("Location", "https://evil.example"), ("Set-Cookie", "a=b"), ("Content-Type", "text/html"),
            ("Access-Control-Allow-Origin", "*"), ("Content-Length", "1"), ("Transfer-Encoding", "chunked"),
            ("Vary", "x"), ("X-A", "b\r\nSet-Cookie: c=d"), ("X A", "b"), ("Sec-Fetch-Site", "same-origin"),
        ]:
            found = await client.call("GET", f"/o/bad-header?name={quote(name)}&value={quote(value, safe='')}")
            assert found.status == 500, name
            assert "set-cookie" not in found.headers and "location" not in found.headers
        for name, value in [
            ("__Host-access", "x"), ("__Host-refresh", "x"), ("a", "b; Domain=evil.example"),
            ("a", "b\r\nX: y"), ("a;b", "c"),
        ]:
            found = await client.call("GET", f"/o/bad-cookie?name={quote(name)}&value={quote(value, safe='')}")
            assert found.status == 500 and "set-cookie" not in found.headers, (name, value)


async def test_a_file_of_a_folder_with_ranges_and_tags(serving, tmp_path):
    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        whole = await client.call("GET", "/o/file?path=a.txt")
        assert (whole.status, whole.body) == (200, b"hello file")
        assert whole.headers["content-disposition"] == 'attachment; filename="a.txt"'
        assert whole.headers["content-type"] == "text/plain; charset=utf-8"
        assert whole.headers["x-content-type-options"] == "nosniff"
        tag = whole.headers["etag"]
        same = await client.call("GET", "/o/file?path=a.txt", headers={"if-none-match": tag})
        assert (same.status, same.body) == (304, b"")
        part = await client.call("GET", "/o/file?path=a.txt", headers={"range": "bytes=6-"})
        assert (part.status, part.body, part.headers["content-range"]) == (206, b"file", "bytes 6-9/10")
        other = await client.call("GET", "/o/file?path=a.txt", headers={"range": "bytes=6-", "if-range": '"old"'})
        assert (other.status, other.body) == (200, b"hello file")
        outside = await client.call("GET", "/o/file?path=a.txt", headers={"range": "bytes=99-"})
        assert (outside.status, outside.headers["content-range"]) == (416, "bytes */10")
        head = await client.call("HEAD", "/o/file?path=big.bin")
        assert (head.status, head.body, head.headers["content-length"]) == (200, b"", str(len(BIG)))
        big = await client.call("GET", "/o/file?path=big.bin", headers={"accept-encoding": "gzip"})
        assert big.status == 200 and big.body == BIG
        piece = await client.call("GET", "/o/file?path=big.bin", headers={"range": "bytes=100000-999999"})
        assert piece.status == 206 and piece.body == BIG[100000:1000000]
        # A page of a user is saved, never shown.
        page = await client.call("GET", "/o/file?path=page.html&inline=true")
        assert page.headers["content-disposition"].startswith("attachment")


async def test_no_path_leaves_the_folder(serving, tmp_path):
    from urllib.parse import quote

    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        for bad in [
            "../secret.txt", "a/../../secret.txt", "/etc/passwd", "out", "up/secret.txt", ".env", "a.txt\0.png",
            "..\\secret.txt", "up/top/secret.txt", "", ".", "nothing",
        ]:
            found = await client.call("GET", f"/o/file?path={quote(bad, safe='')}")
            assert found.status == 404 and b"secret" not in found.body, bad
        assert (await client.call("GET", "/o/no-folder")).status == 500


async def test_a_name_of_a_download_is_data(serving, tmp_path):
    from urllib.parse import quote

    async with serving(App(Outs, config=_config(_folder(tmp_path)))) as (client, _):
        for name, header in [
            ("../../etc/x.csv", 'attachment; filename="x.csv"'),
            ('a"\r\nSet-Cookie: b=1.txt', "attachment; filename=\"a_Set-Cookie: b=1.txt\"; filename*=UTF-8''a%22Set-Cookie%3A%20b%3D1.txt"),
            ("é.pdf", "attachment; filename=\"_.pdf\"; filename*=UTF-8''%C3%A9.pdf"),
        ]:
            found = await client.call("GET", f"/o/data?name={quote(name, safe='')}")
            assert (found.status, found.headers["content-disposition"]) == (200, header)
            assert "set-cookie" not in found.headers
        shown = await client.call("GET", "/o/data?name=a.png&inline=true", headers={"range": "bytes=2-4"})
        assert (shown.status, shown.body) == (206, b"234")
        assert shown.headers["content-disposition"] == 'inline; filename="a.png"'


@unit(path="/s")
class Shared:
    @query(path="/r", public=True, share=True)
    async def reply(self) -> Reply[TaskOut]:
        return Reply(TaskOut(1, "a"))


@unit(path="/s")
class Once:
    @command(path="/r", allow="x", once=True)
    async def reply(self) -> Reply[TaskOut]:
        return Reply(TaskOut(1, "a"))


@unit(path="/s")
class Tagged:
    @query(path="/r", public=True, etag=True)
    async def file(self) -> File:
        return File.of(b"a", "a")


@unit(path="/s")
class Bare:
    @query(path="/r", public=True)
    async def reply(self) -> Reply:
        return Reply(None)


@pytest.mark.parametrize("bad", [Shared, Once, Tagged, Bare])
def test_words_that_do_not_go_together_stop_the_start(bad):
    with pytest.raises(StartupError):
        App(bad, config=TCP, tokens={} if bad is not Once else None)


def test_a_folder_that_is_not_there_stops_the_start(tmp_path):
    with pytest.raises(StartupError, match="there is no folder"):
        App(Outs, config=_config(tmp_path / "none"))
    with pytest.raises(StartupError, match="exact origins"):
        App(Outs, config=TCP + '[answers]\nredirects = ["https://a.example/path"]\n')


async def test_the_api_description_names_the_media_types(serving, tmp_path):
    async with serving(App(Outs, config=_config(_folder(tmp_path)) + '[modules]\nuse = ["openapi"]\n')) as (client, _):
        paths = (await client.call("GET", "/openapi.json")).json["paths"]
        assert list(paths["/o/html"]["get"]["responses"]["200"]["content"]) == ["text/html; charset=utf-8"]
        assert list(paths["/o/png"]["get"]["responses"]["200"]["content"]) == ["image/png"]
        either = paths["/o/task/{id}"]["get"]["responses"]
        assert "303" in either and "application/json" in either["200"]["content"]
        assert "200" not in paths["/o/go"]["get"]["responses"]


@unit(path="/c")
class Page:
    @query(path="/h", public=True)
    async def page(self) -> Html:
        return Html("<p>")


async def test_only_an_http_client_gets_a_page_never_a_module(tmp_path):
    from vector2.errors import Invalid
    from vector2.testing import Client

    app = file_app(tmp_path, TCP + '[modules]\nuse = ["testing"]\n', Page)
    async with Client(app) as client:
        found = await client.get("/c/h")
        assert (found.status, found.body) == (200, b"<p>")
        # `client.call` calls as a module does.
        with pytest.raises(Invalid, match="cannot be a tool"):
            await client.call(Page.page)


FIXED = [Header("Cache-Control", "no-store")]


@unit(path="/h")
class Kept:
    @query(path="/file", public=True, success=Ok(headers=FIXED))
    async def file(self, path: str) -> File:
        return File.at("docs", path)

    @query(path="/go", public=True, success=Ok(headers=FIXED))
    async def go(self) -> Redirect:
        return Redirect("/o/html")


async def test_fixed_headers_stand_on_every_file_and_redirect(serving, tmp_path):
    async with serving(App(Kept, config=_config(_folder(tmp_path)))) as (client, _):
        small = await client.call("GET", "/h/file?path=a.txt")
        for path, headers, status in [
            ("a.txt", {}, 200),
            ("big.bin", {}, 200),
            ("big.bin", {"range": "bytes=0-9"}, 206),
            ("a.txt", {"if-none-match": small.headers["etag"]}, 304),
        ]:
            found = await client.call("GET", f"/h/file?path={path}", headers=headers)
            assert (found.status, found.headers.get("cache-control")) == (status, "no-store"), path
        moved = await client.call("GET", "/h/go")
        assert (moved.status, moved.headers["cache-control"]) == (303, "no-store")


@unit(path="/x")
class CreatedFile:
    @command(path="/r", public=True, success=Created("/x"))
    async def file(self) -> File:
        return File.of(b"a", "a")


def test_a_file_has_no_status_of_success():
    with pytest.raises(StartupError, match="statuses of their own"):
        App(CreatedFile, config=TCP)


RUNS: list[int] = []


@unit(path="/t")
class Together:
    @query(path="/html", public=True, share=True)
    async def page(self) -> Html:
        RUNS.append(1)
        await asyncio.sleep(0.2)
        return Html("<p>one</p>")

    @query(path="/go", public=True, share=True)
    async def go(self) -> Redirect:
        RUNS.append(2)
        await asyncio.sleep(0.2)
        return Redirect("/o/html", 307)


async def test_a_shared_answer_keeps_its_status_and_headers(serving):
    async with serving(App(Together, config=TCP)) as (client, _):
        RUNS.clear()
        for one in await asyncio.gather(*[client.call("GET", "/t/html") for _ in range(3)]):
            assert (one.status, one.headers["content-type"], one.text) == (200, "text/html; charset=utf-8", "<p>one</p>")
        for one in await asyncio.gather(*[client.call("GET", "/t/go") for _ in range(3)]):
            assert (one.status, one.headers["location"]) == (307, "/o/html")
        assert RUNS == [1, 2]
