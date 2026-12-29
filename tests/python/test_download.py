"""`Download`, a file of `Storage` as an answer: who gets it, what of HTTP it can,
and what stays open for a slow client and for one that leaves. The last two are
proven for `File` too."""

import asyncio
import os
import socket
import ssl
import sys
import time

import pytest

from conftest import TCP, file_app
from vector2 import App, Caller, Download, File, Reply, Request, command, query, raw, unit
from vector2.errors import StartupError
from vector2.storage import FileRef, Storage

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="files of local storage and /proc")

# Far more than the buffers of a socket, so a client that stops reading stops the server.
BIG = bytes(range(256)) * 200_000
SMALL = b"0123456789"
TOKENS = {
    "ann": Caller("one", "ann", ["docs:read"]),
    "bob": Caller("two", "bob", ["docs:read"]),
    "eve": Caller("one", "eve", []),
}


@unit(path="/d")
class Docs:
    files: Storage

    @raw("PUT", "/put/{name}", allow="docs:read")
    async def put(self, name: str, request: Request) -> Reply[bytes]:
        await self.files.put(f"docs/{name}", request.body)
        return Reply(b"", status=204)

    @command(path="/cut/{name}", allow="docs:read")
    async def cut(self, name: str) -> None:
        await self.files.put(f"docs/{name}", b"short")

    @command(path="/remove/{name}", allow="docs:read")
    async def remove(self, name: str) -> None:
        await self.files.delete(FileRef(f"docs/{name}"))

    @query(path="/get/{name}", allow="docs:read")
    async def get(self, name: str, inline: bool = False, as_: str | None = None) -> Download:
        return Download(FileRef(f"docs/{name}"), name=as_, inline=inline, storage=self.files)

    @query(path="/path", allow="docs:read")
    async def path(self, ref: str) -> Download:
        return Download(FileRef(ref))

    @query(path="/open", public=True)
    async def open(self) -> Download:
        return Download(FileRef("docs/a.txt"))


@unit(path="/f")
class Folder:
    @query(path="/big", public=True)
    async def big(self) -> File:
        return File.at("docs", "big.bin")


def _config(tmp_path, more: str = "") -> str:
    folder = tmp_path / "plain"
    folder.mkdir(exist_ok=True)
    (folder / "big.bin").write_bytes(BIG)
    return (
        TCP + '[modules]\nuse = ["local"]\n[storage]\nkind = "local"\n'
        + f'[answers]\nfolders = {{ docs = "{folder}" }}\n' + more
    )


async def _put(client, token: str, name: str, data: bytes) -> None:
    reply = await client.call("PUT", f"/d/put/{name}", data, client.bearer(token))
    assert reply.status == 204, reply.body


async def test_the_right_of_the_caller_is_asked_before_the_first_byte(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    async with serving(App(Docs, config=_config(tmp_path), tokens=TOKENS)) as (client, _):
        await _put(client, "ann", "a.txt", SMALL)
        ann, bob = client.bearer("ann"), client.bearer("bob")
        mine = await client.call("GET", "/d/get/a.txt", headers=ann)
        assert (mine.status, mine.body) == (200, SMALL), mine.body
        assert mine.headers["content-disposition"] == 'attachment; filename="a.txt"'
        assert mine.headers["content-type"] == "text/plain; charset=utf-8"
        assert mine.headers["x-content-type-options"] == "nosniff"
        assert (await client.call("GET", "/d/get/a.txt")).status == 401
        assert (await client.call("GET", "/d/get/a.txt", headers=client.bearer("eve"))).status == 403
        # Another tenant reads in its own folder, where the file is not.
        far = await client.call("GET", "/d/get/a.txt", headers=bob)
        assert far.status == 404 and SMALL not in far.body, far.body
        assert (await client.call("GET", "/d/get/nothing", headers=ann)).status == 404
        for bad in ["..%2F..%2Fsecret", "%2Fetc%2Fpasswd", "docs%2F..%2F..%2Fx"]:
            found = await client.call("GET", f"/d/path?ref={bad}", headers=ann)
            assert found.status in (400, 403, 404, 422), (bad, found.status, found.body)
        # A public route has no caller, so no tenant, as for storage.get.
        assert (await client.call("GET", "/d/open")).status == 403


async def test_ranges_tags_and_head(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    async with serving(App(Docs, config=_config(tmp_path), tokens=TOKENS)) as (client, _):
        await _put(client, "ann", "a.txt", SMALL)
        await _put(client, "ann", "big.bin", BIG[:1_000_000])
        await _put(client, "ann", "empty", b"")
        ann = client.bearer("ann")

        async def get(path, method="GET", **headers):
            sent = {**ann, **{name.replace("_", "-"): value for name, value in headers.items()}}
            return await client.call(method, path, headers=sent)

        whole = await get("/d/get/a.txt")
        tag = whole.headers["etag"]
        part = await get("/d/get/a.txt", range="bytes=2-4")
        assert (part.status, part.body, part.headers["content-range"]) == (206, b"234", "bytes 2-4/10")
        assert (await get("/d/get/a.txt", range="bytes=20-")).status == 416
        assert (await get("/d/get/a.txt", range="bytes=2-4", if_range='"other"')).status == 200
        same = await get("/d/get/a.txt", if_none_match=tag)
        assert (same.status, same.body, same.headers["etag"]) == (304, b"", tag)
        head = await get("/d/get/big.bin", "HEAD")
        assert (head.status, head.headers["content-length"], head.body) == (200, "1000000", b"")
        large = await get("/d/get/big.bin")
        assert large.body == BIG[:1_000_000]
        middle = await get("/d/get/big.bin", range="bytes=500000-899999")
        assert (middle.status, middle.body) == (206, BIG[500_000:900_000])
        assert (await get("/d/get/empty")).body == b""
        named = await get("/d/get/a.txt?as_=caf%C3%A9.txt&inline=true")
        assert named.headers["content-disposition"] == "inline; filename=\"caf_.txt\"; filename*=UTF-8''caf%C3%A9.txt"


def _open(port: int, path: str, token: str | None) -> tuple[ssl.SSLSocket, bytes]:
    """Sends a GET and reads only the head of the answer."""
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    plain = socket.socket()
    plain.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
    plain.settimeout(10)
    plain.connect(("127.0.0.1", port))
    held = context.wrap_socket(plain, server_hostname="localhost")
    auth = "" if token is None else f"authorization: Bearer {token}\r\n"
    held.sendall(f"GET {path} HTTP/1.1\r\nhost: localhost\r\n{auth}\r\n".encode())
    head = b""
    while b"\r\n\r\n" not in head:
        piece = held.recv(1024)
        assert piece, head
        head += piece
    return held, head


def _holds(name: str) -> int:
    """How many open files of this process are `name`. The server runs in it."""
    count = 0
    for fd in os.listdir("/proc/self/fd"):
        try:
            count += os.readlink(f"/proc/self/fd/{fd}").split(" (deleted)")[0].endswith(name)
        except OSError:
            pass
    return count


async def _until(check, what: str, seconds: float = 10):
    end = time.monotonic() + seconds
    while not await check():
        assert time.monotonic() < end, what
        await asyncio.sleep(0.05)


# One client may hold a quarter of `max_live`: here one place.
_LIVE = "[limits]\nmax_live = 4\nwrite_timeout = 60\n"


async def _slow_and_leaving(client, server, path: str, token: str | None, name: str):
    headers = {} if token is None else client.bearer(token)
    before = _holds(name)
    held, head = await asyncio.to_thread(_open, server.port, path, token)
    assert b" 200 " in head.split(b"\r\n")[0], head

    async def open_file():
        return _holds(name) == before + 1

    await _until(open_file, "the file is not open while it is sent")
    # The client reads nothing: the file stays open and the place is taken.
    await asyncio.sleep(0.5)
    assert _holds(name) == before + 1
    busy = await client.call("GET", path, headers=headers)
    # The share of this client is used up.
    assert busy.status == 429, busy.status
    # A HEAD runs the method and takes no place: no worker is held.
    assert (await client.call("HEAD", path, headers=headers)).status == 200
    held.close()

    async def closed():
        return _holds(name) == before

    await _until(closed, "the file is still open after the client left")

    async def free():
        reply = await client.call("GET", path, headers={**headers, "range": "bytes=0-399999"})
        return reply.status == 206 and reply.body == BIG[:400_000]

    await _until(free, "the place was not given back")


async def test_a_slow_download_holds_a_place_and_a_client_that_leaves_frees_it(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    async with serving(App(Docs, config=_config(tmp_path, _LIVE + "max_body_bytes = 60000000\n"), tokens=TOKENS)) as (
        client, server,
    ):
        await _put(client, "ann", "big.bin", BIG)
        await _slow_and_leaving(client, server, "/d/get/big.bin", "ann", "/docs/big.bin")
        # More clients that leave than one tenant has places in the storage module:
        # each place came back.
        for _ in range(40):
            held, head = await asyncio.to_thread(_open, server.port, "/d/get/big.bin", "ann")
            assert b" 200 " in head.split(b"\r\n")[0], head
            held.close()

            async def closed():
                return _holds("/docs/big.bin") == 0

            await _until(closed, "a file stayed open")


async def test_a_slow_file_holds_a_place_and_a_client_that_leaves_frees_it(serving, tmp_path):
    async with serving(App(Folder, config=_config(tmp_path, _LIVE))) as (client, server):
        await _slow_and_leaving(client, server, "/f/big", None, "/plain/big.bin")


async def _rest(held: ssl.SSLSocket, head: bytes) -> bytes:
    def read():
        lines, _, body = head.partition(b"\r\n\r\n")
        length = next(int(line.split(b":")[1]) for line in lines.lower().split(b"\r\n") if line.startswith(b"content-length"))
        parts = [body]
        got = len(body)
        while got < length:
            try:
                piece = held.recv(65536)
            except OSError:
                break
            if not piece:
                break
            parts.append(piece)
            got += len(piece)
        held.close()
        return b"".join(parts)

    return await asyncio.to_thread(read)


async def test_a_file_that_is_removed_or_replaced_while_it_is_sent(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    config = _config(tmp_path, "[limits]\nwrite_timeout = 60\nmax_body_bytes = 60000000\n")
    async with serving(App(Docs, config=config, tokens=TOKENS)) as (client, server):
        for change in ["remove", "cut"]:
            await _put(client, "ann", "big.bin", BIG)
            held, head = await asyncio.to_thread(_open, server.port, "/d/get/big.bin", "ann")
            reply = await client.call("POST", f"/d/{change}/big.bin", headers=client.bearer("ann"))
            assert reply.status in (200, 204), reply.body
            # Local storage holds the open file: the version that was asked for arrives whole.
            assert await _rest(held, head) == BIG, change
        assert (await client.call("GET", "/d/get/big.bin", headers=client.bearer("ann"))).body == b"short"


async def test_a_file_that_becomes_shorter_breaks_the_answer_off(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    config = _config(tmp_path, "[limits]\nwrite_timeout = 60\nmax_body_bytes = 60000000\n")
    async with serving(App(Docs, config=config, tokens=TOKENS)) as (client, server):
        await _put(client, "ann", "big.bin", BIG)
        held, head = await asyncio.to_thread(_open, server.port, "/d/get/big.bin", "ann")
        stored = [one for one in tmp_path.rglob("big.bin") if one.parent.name == "docs"]
        assert len(stored) == 1, stored
        os.truncate(stored[0], 1000)
        got = await _rest(held, head)
        # Never a full answer, and never bytes that the file did not have.
        assert len(got) < len(BIG) and got == BIG[: len(got)]


async def test_the_test_client_gets_the_whole_of_a_file(tmp_path, monkeypatch):
    from vector2.testing import Client

    monkeypatch.chdir(tmp_path)
    config = _config(tmp_path, "[limits]\nmax_body_bytes = 60000000\n").replace(
        'use = ["local"]', 'use = ["local", "testing"]'
    )
    app = file_app(tmp_path, config, Docs, Folder, tokens=TOKENS)
    async with Client(app) as client:
        ann = TOKENS["ann"]
        for name, data in [("a.txt", SMALL), ("mid.bin", BIG[:700_000])]:
            assert (await client.request("PUT", f"/d/put/{name}", content=data, caller=ann)).status == 204
            found = await client.get(f"/d/get/{name}", caller=ann)
            assert (found.status, found.body) == (200, data), found.status
        big = await client.get("/f/big")
        assert (big.status, big.body) == (200, BIG)
        assert (await client.get("/d/get/a.txt", caller=TOKENS["bob"])).status == 404


def test_a_download_needs_a_storage_module_and_no_etag_of_its_own():
    @unit(path="/x")
    class Bare:
        @query(path="/y", public=True)
        async def y(self) -> Download:
            raise AssertionError("never")

    with pytest.raises(StartupError, match="needs a storage module"):
        App(Bare, config=TCP)

    @unit(path="/x")
    class Tagged:
        @query(path="/y", public=True, etag=True)
        async def y(self) -> Download:
            raise AssertionError("never")

    with pytest.raises(StartupError, match="ETag of their own"):
        App(Tagged, config=TCP)
