"""File routes over the real HTTP/3 server: WebDAV, resumable uploads (tus) and
download links, with curl as the independent client.

Storage is the in-memory backend, so this runs on every platform. Links are
checked with the same key and clock as the server. Each test turns the routes on
through `[files]` in the app's config and gives the app a `Storage` object.
"""

import asyncio
import contextlib
import re

import pytest

from files_memory import MemoryBackend
from vector2 import App, Caller, Secret, query, unit
from vector2.data import batch
from vector2.files.routes import file_units
from vector2.storage import Storage, StorageSettings
from vector2.storage.port import FileRef
from vector2.core.osfs import selector_loop_factory

KEY = Secret("k" * 40)
WRITER = Caller("acme", "u1", ("files:read", "files:write"))
READER = Caller("acme", "u2", ("files:read",))
OTHER = Caller("globex", "u3", ("files:read", "files:write"))
SHARER = Caller("acme", "u4", ("files:read", "files:share"))
TOKENS = {"writer": WRITER, "reader": READER, "other": OTHER}
TUS = ("-H", "Tus-Resumable: 1.0.0")


class Clock:
    def __init__(self, now: float = 1_000_000.0):
        self.now = now

    def __call__(self) -> float:
        return self.now


@unit(path="/plain")
class Plain:
    @query(public=True)
    def hello(self) -> str:
        return "hi"


async def call(tls, port, method, path, *options, token=None):
    """Sends one request and returns (status, headers, body) with lower-case header names."""
    flags = ["-I"] if method == "HEAD" else ["-i", "-X", method]
    process = await tls.start(port, path, *flags, *options, token=token)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers: dict[str, list[str]] = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers.setdefault(name.lower(), []).append(value.strip())
    return status, headers, body


@contextlib.contextmanager
def as_caller(caller: Caller):
    """A request of this caller, as a route makes one. Used to mint links in a test."""
    token = batch._request.set(batch._Request("test", caller, False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


def make_app(tmp_path, monkeypatch, storage, **files):
    """An app with WebDAV, uploads and links on, unless `files` turns some off."""
    monkeypatch.chdir(tmp_path)
    flags = {"webdav": True, "resumable": True, "links": True, "quota_bytes": 4096, **files}
    return App(Plain, tokens=TOKENS, provide=[storage], config={"files": flags})


def storage_with(clock: Clock | None = None) -> Storage:
    settings = StorageSettings(max_size=4096, signing_key=KEY, max_link_seconds=3600)
    return Storage(MemoryBackend(), settings, clock=clock or Clock())


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def tus_id(headers) -> str:
    return headers["location"][0].rsplit("/", 1)[1]


# ---- Configuration ------------------------------------------------------------------------------


def test_no_file_route_without_the_flags():
    assert file_units(_config({})) == ()
    assert file_units(_config({"files": {}})) == ()
    assert file_units(_config({"files": {"webdav": False, "resumable": False, "links": False}})) == ()


def test_each_flag_adds_its_unit():
    assert len(file_units(_config({"files": {"webdav": True}}))) == 1
    assert len(file_units(_config({"files": {"resumable": True, "links": True}}))) == 2


def _config(sections: dict):
    from vector2.config.settings import Config

    return Config(sections)


# ---- WebDAV --------------------------------------------------------------------------------------


def test_webdav_upload_list_and_download(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        status, _, _ = await call(tls, port, "PUT", "/dav/docs/hello.txt", "--data-binary", "hello world",
                                  token="writer")
        assert status == 201
        status, _, body = await call(tls, port, "PROPFIND", "/dav/docs", "-H", "Depth: 1", token="writer")
        assert status == 207
        assert b"hello.txt" in body
        status, headers, body = await call(tls, port, "GET", "/dav/docs/hello.txt", token="writer")
        assert (status, body) == (200, b"hello world")
        assert headers["content-type"] == ["text/plain"]

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_webdav_range_and_head(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/r.txt", "--data-binary", "0123456789", token="writer")
        status, headers, body = await call(tls, port, "GET", "/dav/r.txt", "-H", "Range: bytes=2-4",
                                           token="writer")
        assert (status, body) == (206, b"234")
        assert headers["content-range"] == ["bytes 2-4/10"]
        assert (await call(tls, port, "HEAD", "/dav/r.txt", token="writer"))[0] == 200

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_webdav_needs_a_token_and_the_write_permission(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        assert (await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "x"))[0] == 401
        status, _, _ = await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "x", token="reader")
        assert status == 403
        assert (await call(tls, port, "GET", "/dav/x.txt", token="reader"))[0] == 404

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_webdav_tenants_do_not_see_each_other(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/private.txt", "--data-binary", "acme only", token="writer")
        assert (await call(tls, port, "GET", "/dav/private.txt", token="other"))[0] == 404

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_webdav_path_traversal_is_refused(tls, tmp_path, monkeypatch):
    storage = storage_with()

    async def main(server):
        port = server.port
        status, _, _ = await call(tls, port, "PUT", "/dav/a/%2e%2e/%2e%2e/escape.txt", "--data-binary", "x",
                                  token="writer")
        assert status >= 400
        status, _, _ = await call(tls, port, "PUT", "/dav/..%2f..%2fescape.txt", "--data-binary", "x",
                                  token="writer")
        assert status >= 400
        # Nothing was written outside the tenant folder.
        assert not any(key[-1].endswith("escape.txt") for key in storage._backend.store)

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_webdav_quota_is_enforced(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        status, _, body = await call(tls, port, "PUT", "/dav/big.bin", "--data-binary", "x" * 5000,
                                     token="writer")
        assert status == 507
        assert b"E_QUOTA" in body
        assert (await call(tls, port, "PUT", "/dav/ok.bin", "--data-binary", "x" * 1000, token="writer"))[0] == 201

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


# ---- Resumable uploads (tus) --------------------------------------------------------------------


def test_tus_create_resume_and_finish(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        status, headers, _ = await call(
            tls, port, "POST", "/uploads", *TUS,
            "-H", "Upload-Length: 10", "-H", "Vector-Path: docs/t.bin", token="writer",
        )
        assert status == 201
        assert headers["tus-resumable"] == ["1.0.0"]
        path = f"/uploads/{tus_id(headers)}"
        patch = ("-H", "Content-Type: application/offset+octet-stream", *TUS)
        status, headers, _ = await call(tls, port, "PATCH", path, *patch, "-H", "Upload-Offset: 0",
                                        "--data-binary", "01234", token="writer")
        assert (status, headers["upload-offset"]) == (204, ["5"])
        # The connection drops here. A client asks how far the server got, then sends the rest.
        status, headers, _ = await call(tls, port, "HEAD", path, *TUS, token="writer")
        assert (status, headers["upload-offset"]) == (200, ["5"])
        status, headers, _ = await call(tls, port, "PATCH", path, *patch, "-H", "Upload-Offset: 5",
                                        "--data-binary", "56789", token="writer")
        assert (status, headers["upload-offset"]) == (204, ["10"])
        status, _, body = await call(tls, port, "GET", "/dav/docs/t.bin", token="writer")
        assert (status, body) == (200, b"0123456789")

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_tus_options_and_wrong_offset(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        status, headers, _ = await call(tls, port, "OPTIONS", "/uploads", token="writer")
        assert status == 200
        assert headers["tus-version"] == ["1.0.0"]
        assert "tus-max-size" in headers
        _, headers, _ = await call(tls, port, "POST", "/uploads", *TUS, "-H", "Upload-Length: 4",
                                   "-H", "Vector-Path: w.bin", token="writer")
        path = f"/uploads/{tus_id(headers)}"
        status, headers, _ = await call(tls, port, "PATCH", path, "-H", "Content-Type: application/offset+octet-stream",
                                        *TUS, "-H", "Upload-Offset: 2", "--data-binary", "ab", token="writer")
        assert (status, headers["upload-offset"]) == (409, ["0"])
        assert (await call(tls, port, "DELETE", path, *TUS, token="writer"))[0] == 204
        assert (await call(tls, port, "HEAD", path, *TUS, token="writer"))[0] == 404

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_tus_quota_and_size_are_checked_when_the_upload_starts(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        # Over the quota: the full length is reserved when the upload starts, so it is refused now.
        status, _, body = await call(tls, port, "POST", "/uploads", *TUS, "-H", "Upload-Length: 9999",
                                     "-H", "Vector-Path: big.bin", token="writer")
        assert status == 507
        assert b"E_QUOTA" in body
        # Over the upload limit.
        status, _, body = await call(tls, port, "POST", "/uploads", *TUS, "-H", "Upload-Length: 200000",
                                     "-H", "Vector-Path: huge.bin", token="writer")
        assert status == 413

    serve(make_app(tmp_path, monkeypatch, storage_with(), upload_max_bytes=100_000, quota_bytes=4096),
          tls, main)


# ---- Signed links and share links ---------------------------------------------------------------


def test_signed_link_serves_the_file(tls, tmp_path, monkeypatch):
    storage = storage_with()

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/pics/cat.png", "--data-binary", "PNGDATA", token="writer")
        with as_caller(WRITER):
            link = storage.signed_url(FileRef("pics/cat.png"), expires="5m")
        assert link.startswith("/files?t=")
        status, headers, body = await call(tls, port, "GET", link)
        assert (status, body) == (200, b"PNGDATA")
        assert headers["content-type"] == ["image/png"]
        status, headers, body = await call(tls, port, "GET", link, "-H", "Range: bytes=0-2")
        assert (status, body) == (206, b"PNG")

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_share_link_serves_the_file(tls, tmp_path, monkeypatch):
    storage = storage_with()

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/notes.txt", "--data-binary", "shared text", token="writer")
        with as_caller(SHARER):
            link = storage.share_link(FileRef("notes.txt"), SHARER, expires="5m")
        assert link.startswith("/files/share?")
        assert (await call(tls, port, "GET", link))[2] == b"shared text"

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_forged_link_is_refused(tls, tmp_path, monkeypatch):
    storage = storage_with()

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/f.txt", "--data-binary", "secret", token="writer")
        with as_caller(WRITER):
            link = storage.signed_url(FileRef("f.txt"), expires="5m")
        signature = link.rsplit("s=", 1)[1]
        flipped = ("0" if signature[0] != "0" else "1") + signature[1:]
        assert (await call(tls, port, "GET", link.replace(signature, flipped)))[0] == 403
        assert (await call(tls, port, "GET", link.replace("p=f.txt", "p=other.txt")))[0] == 403
        assert (await call(tls, port, "GET", link.split("?")[0]))[0] == 403
        assert (await call(tls, port, "GET", link))[0] == 200

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_expired_link_is_refused(tls, tmp_path, monkeypatch):
    clock = Clock()
    storage = storage_with(clock)

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/old.txt", "--data-binary", "old", token="writer")
        with as_caller(SHARER):
            link = storage.signed_url(FileRef("old.txt"), expires="5m")
            share = storage.share_link(FileRef("old.txt"), SHARER, expires="5m")
        assert (await call(tls, port, "GET", link))[0] == 200
        clock.now += 301
        assert (await call(tls, port, "GET", link))[0] == 403
        assert (await call(tls, port, "GET", share))[0] == 403

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_link_to_another_tenant_folder_reads_nothing(tls, tmp_path, monkeypatch):
    storage = storage_with()

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/mine.txt", "--data-binary", "acme", token="writer")
        with as_caller(OTHER):
            link = storage.signed_url(FileRef("mine.txt"), expires="5m")
        # A link made for globex names globex's folder, which holds no such file.
        assert (await call(tls, port, "GET", link))[0] == 404

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)


def test_routes_are_off_without_the_flags(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        assert (await call(tls, port, "PROPFIND", "/dav/x", "-H", "Depth: 0", token="writer"))[0] == 404
        assert (await call(tls, port, "GET", "/files?t=x", token="writer"))[0] == 404
        assert (await call(tls, port, "POST", "/uploads", *TUS, token="writer"))[0] == 404

    monkeypatch.chdir(tmp_path)
    serve(App(Plain, tokens=TOKENS, provide=[storage_with()], config={}), tls, main)


# ---- Streamed downloads, deep paths, HEAD, locks and PROPPATCH ----------------------------------


def big_storage() -> Storage:
    settings = StorageSettings(max_size=1 << 20, signing_key=KEY, max_link_seconds=3600)
    return Storage(MemoryBackend(), settings, clock=Clock())


def test_a_large_download_streams_intact(tls, tmp_path, monkeypatch):
    data = bytes(range(256)) * 800  # 200 KiB: more than the pipe holds at once
    (tmp_path / "big.bin").write_bytes(data)

    async def main(server):
        port = server.port
        status, _, _ = await call(tls, port, "PUT", "/dav/big.bin", "--data-binary", f"@{tmp_path / 'big.bin'}", token="writer")
        assert status == 201
        status, headers, body = await call(tls, port, "GET", "/dav/big.bin", token="writer")
        assert (status, body) == (200, data)
        assert headers["content-length"] == [str(len(data))]

    app = make_app(tmp_path, monkeypatch, big_storage(), quota_bytes=1 << 20)
    serve(app, tls, main)


def test_a_deep_path_has_one_route(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        deep = "/dav/a/b/c/d/e/f/g/h/i/j/deep.txt"  # ten folders: more than the old eight-depth routes
        assert (await call(tls, port, "PUT", deep, "--data-binary", "deep", token="writer"))[0] == 201
        status, _, body = await call(tls, port, "GET", deep, token="writer")
        assert (status, body) == (200, b"deep")
        assert (await call(tls, port, "PROPFIND", "/dav/a/b/c", "-H", "Depth: 0", token="writer"))[0] == 207

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_head_says_the_length_of_the_file(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/len.txt", "--data-binary", "0123456789", token="writer")
        status, headers, body = await call(tls, port, "HEAD", "/dav/len.txt", token="writer")
        assert status == 200
        assert headers["content-length"] == ["10"]
        assert body == b""

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_lock_conflict_is_423_and_the_token_releases_it(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "one", token="writer")
        status, headers, body = await call(tls, port, "LOCK", "/dav/x.txt", "-H", "Timeout: Second-600",
                                           token="writer")
        assert status == 200
        assert b"<D:exclusive/>" in body
        token = headers["lock-token"][0]
        # Another LOCK, and a write without the token, both wait behind the lock.
        assert (await call(tls, port, "LOCK", "/dav/x.txt", token="writer"))[0] == 423
        assert (await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "two", token="writer"))[0] == 423
        assert (await call(tls, port, "DELETE", "/dav/x.txt", token="writer"))[0] == 423
        # The token in If lets the holder write.
        status, _, _ = await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "three",
                                  "-H", f"If: (<{token.strip('<>')}>)", token="writer")
        assert status in (201, 204)
        # A wrong token does not unlock; the right one does.
        bad = await call(tls, port, "UNLOCK", "/dav/x.txt", "-H", "Lock-Token: <opaquelocktoken:nope>",
                         token="writer")
        assert bad[0] == 409
        assert (await call(tls, port, "UNLOCK", "/dav/x.txt", "-H", f"Lock-Token: {token}", token="writer"))[0] == 204
        assert (await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "four", token="writer"))[0] < 300

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_proppatch_answers_207_and_refuses_each_property(tls, tmp_path, monkeypatch):
    patch = (b'<?xml version="1.0" encoding="utf-8"?><D:propertyupdate xmlns:D="DAV:"><D:set><D:prop>'
             b"<D:displayname>x</D:displayname></D:prop></D:set></D:propertyupdate>")

    (tmp_path / "patch.xml").write_bytes(patch)
    patch_arg = f"@{tmp_path / 'patch.xml'}"

    async def main(server):
        port = server.port
        await call(tls, port, "PUT", "/dav/p.txt", "--data-binary", "p", token="writer")
        status, _, body = await call(tls, port, "PROPPATCH", "/dav/p.txt", "--data-binary", patch_arg,
                                     "-H", "Content-Type: application/xml", token="writer")
        assert status == 207
        assert b"403 Forbidden" in body and b"displayname" in body
        assert (await call(tls, port, "PROPPATCH", "/dav/missing.txt", "--data-binary", patch_arg,
                           token="writer"))[0] == 404

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_a_lock_holds_only_in_its_own_tenant(tls, tmp_path, monkeypatch):
    # The same path in another tenant is another file, so a lock must not reach it.
    async def main(server):
        port = server.port
        assert (await call(tls, port, "LOCK", "/dav/x.txt", token="writer"))[0] == 200
        assert (await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "mine", token="other"))[0] == 201
        assert (await call(tls, port, "LOCK", "/dav/x.txt", token="other"))[0] == 200
        assert (await call(tls, port, "PUT", "/dav/x.txt", "--data-binary", "w", token="writer"))[0] == 423

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_copy_move_and_folder_delete_respect_locks(tls, tmp_path, monkeypatch):
    async def main(server):
        port = server.port
        for name in ("a.txt", "b.txt", "dir/c.txt"):
            await call(tls, port, "PUT", f"/dav/{name}", "--data-binary", name, token="writer")
        assert (await call(tls, port, "LOCK", "/dav/b.txt", token="writer"))[0] == 200
        assert (await call(tls, port, "LOCK", "/dav/dir/c.txt", token="writer"))[0] == 200
        to_b = ("-H", "Destination: /dav/b.txt")
        # The locked file is the destination: neither COPY nor MOVE may replace it.
        assert (await call(tls, port, "COPY", "/dav/a.txt", *to_b, token="writer"))[0] == 423
        assert (await call(tls, port, "MOVE", "/dav/a.txt", *to_b, token="writer"))[0] == 423
        assert (await call(tls, port, "GET", "/dav/b.txt", token="writer"))[2] == b"b.txt"
        # A folder with a locked file inside is not deleted or moved away.
        assert (await call(tls, port, "DELETE", "/dav/dir", token="writer"))[0] == 423
        to_new = ("-H", "Destination: /dav/new")
        assert (await call(tls, port, "MOVE", "/dav/dir", *to_new, token="writer"))[0] == 423
        assert (await call(tls, port, "GET", "/dav/dir/c.txt", token="writer"))[2] == b"dir/c.txt"

    serve(make_app(tmp_path, monkeypatch, storage_with()), tls, main)


def test_the_lock_table_is_bounded():
    from vector2.core.errors import Overloaded
    from vector2.files.locks import Locks

    now = [0.0]
    locks = Locks(clock=lambda: now[0], limit=2)
    assert locks.take("a", 10) and locks.take("b", 10)
    with pytest.raises(Overloaded):
        locks.take("c", 10)
    now[0] = 11.0  # expired locks make room
    assert locks.take("c", 10)


def test_downloads_never_run_as_pages_of_the_api(tls, tmp_path, monkeypatch):
    # A tenant may upload HTML or SVG with a script. A public link must not run it on the
    # API's origin, where the victim's session cookie lives.
    storage = storage_with()
    page = "<script>fetch('/me').then(r => r.text()).then(t => alert(t))</script>"

    async def main(server):
        port = server.port
        for name in ("evil.html", "evil.svg", "cat.png"):
            await call(tls, port, "PUT", f"/dav/{name}", "--data-binary", page, token="writer")
        with as_caller(WRITER):
            html = storage.signed_url(FileRef("evil.html"), expires="5m")
            png = storage.signed_url(FileRef("cat.png"), expires="5m")
        with as_caller(SHARER):
            svg = storage.share_link(FileRef("evil.svg"), SHARER, expires="5m")
        answers = [
            await call(tls, port, "GET", html),
            await call(tls, port, "GET", html, "-H", "Range: bytes=0-3"),
            await call(tls, port, "GET", svg),
            await call(tls, port, "GET", "/dav/evil.html", token="writer"),
            await call(tls, port, "GET", "/dav/evil.svg", "-H", "Range: bytes=0-3", token="writer"),
        ]
        for status, headers, _ in answers:
            assert status in (200, 206)
            assert headers["x-content-type-options"] == ["nosniff"]
            assert "sandbox" in headers["content-security-policy"][0]
            assert headers["content-disposition"][0].startswith("attachment")
        # A plain picture still shows in the browser, without scripts.
        status, headers, _ = await call(tls, port, "GET", png)
        assert status == 200 and "content-disposition" not in headers
        assert headers["x-content-type-options"] == ["nosniff"]
        assert "sandbox" in headers["content-security-policy"][0]

    serve(make_app(tmp_path, monkeypatch, storage), tls, main)
