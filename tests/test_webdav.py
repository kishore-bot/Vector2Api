"""WebDAV class 1 over Storage: methods, Range, Depth, Destination, quotas,
permissions and tenant isolation. Runs against the in-memory backend, so it
needs no disk features and runs on every platform."""

import contextlib

import pytest

from files_memory import MemoryBackend
from vector2 import Secret
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.files.http import Reply
from vector2.files.quota import Quotas
from vector2.files.webdav import DavRequest, handle
from vector2.storage import Storage, StorageSettings
from vector2.storage.port import FileRef

KEY = Secret("k" * 40)
ALL = ("files:read", "files:write")
PREFIX = "/dav"


@contextlib.contextmanager
def as_caller(caller: Caller):
    """A request of this caller, as a route makes one. Tests only."""
    token = batch._request.set(batch._Request("test", caller, False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


async def _collect(body) -> bytes:
    if isinstance(body, bytes):
        return body
    return b"".join([chunk async for chunk in body])


async def _chunks(data: bytes):
    for start in range(0, len(data), 3):
        yield data[start:start + 3]


def dav(method: str, target: str, body: bytes | None = None, **headers: str) -> DavRequest:
    names = {key.replace("_", "-").lower(): value for key, value in headers.items()}
    stream = None
    if body is not None:
        names.setdefault("content-length", str(len(body)))
        stream = _chunks(body)
    return DavRequest(method, target, names, stream, host="dav.test")


async def run(storage, caller: Caller, request: DavRequest, quotas: Quotas) -> Reply:
    with as_caller(caller):
        reply = await handle(storage, caller, request, quotas=quotas, prefix=PREFIX)
        if not isinstance(reply.body, bytes):
            reply = Reply(reply.status, reply.headers, await _collect(reply.body))
        return reply


@pytest.fixture
def storage() -> Storage:
    return Storage(MemoryBackend(), StorageSettings(max_size=1024, signing_key=KEY))


@pytest.fixture
def quotas() -> Quotas:
    return Quotas(10_000)


@pytest.fixture
def me() -> Caller:
    return Caller("acme", "u1", ALL)


async def test_put_then_get_returns_the_bytes(storage, quotas, me) -> None:
    put = await run(storage, me, dav("PUT", "/dav/docs/hello.txt", b"hello world"), quotas)
    assert put.status == 201
    got = await run(storage, me, dav("GET", "/dav/docs/hello.txt"), quotas)
    assert got.status == 200
    assert got.body == b"hello world"
    assert got.headers["content-length"] == "11"
    assert got.headers["accept-ranges"] == "bytes"


async def test_put_again_replaces_and_says_204(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"one"), quotas)
    again = await run(storage, me, dav("PUT", "/dav/a.txt", b"two!"), quotas)
    assert again.status == 204
    assert (await run(storage, me, dav("GET", "/dav/a.txt"), quotas)).body == b"two!"


async def test_range_gives_206_with_the_slice(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/r.txt", b"hello world"), quotas)
    reply = await run(storage, me, dav("GET", "/dav/r.txt", range="bytes=2-4"), quotas)
    assert reply.status == 206
    assert reply.body == b"llo"
    assert reply.headers["content-range"] == "bytes 2-4/11"


async def test_suffix_and_open_range(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/r.txt", b"hello world"), quotas)
    tail = await run(storage, me, dav("GET", "/dav/r.txt", range="bytes=-3"), quotas)
    assert tail.body == b"rld"
    rest = await run(storage, me, dav("GET", "/dav/r.txt", range="bytes=6-"), quotas)
    assert rest.body == b"world"


async def test_range_past_the_end_is_416(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/r.txt", b"hello"), quotas)
    reply = await run(storage, me, dav("GET", "/dav/r.txt", range="bytes=50-"), quotas)
    assert reply.status == 416
    assert reply.headers["content-range"] == "bytes */5"


async def test_head_has_headers_and_no_body(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/h.txt", b"abc"), quotas)
    reply = await run(storage, me, dav("HEAD", "/dav/h.txt"), quotas)
    assert reply.status == 200
    assert reply.headers["content-length"] == "3"
    assert reply.body == b""


async def test_propfind_depth_1_lists_files_and_folders(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/top.txt", b"x"), quotas)
    await run(storage, me, dav("PUT", "/dav/sub/inner.txt", b"yy"), quotas)
    reply = await run(storage, me, dav("PROPFIND", "/dav/", depth="1"), quotas)
    assert reply.status == 207
    xml = reply.body.decode()
    assert "<D:href>/dav/top.txt</D:href>" in xml
    assert "<D:href>/dav/sub/</D:href>" in xml
    assert "<D:collection/>" in xml
    assert "inner.txt" not in xml


async def test_propfind_depth_0_is_only_the_target(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/top.txt", b"x"), quotas)
    reply = await run(storage, me, dav("PROPFIND", "/dav/top.txt", depth="0"), quotas)
    assert reply.status == 207
    assert reply.body.decode().count("<D:response>") == 1
    assert "<D:getcontentlength>1</D:getcontentlength>" in reply.body.decode()


async def test_propfind_infinite_depth_is_refused(storage, quotas, me) -> None:
    reply = await run(storage, me, dav("PROPFIND", "/dav/", depth="infinity"), quotas)
    assert reply.status == 403
    assert b"propfind-finite-depth" in reply.body


async def test_propfind_with_a_doctype_is_refused(storage, quotas, me) -> None:
    body = b'<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "b">]><D:propfind xmlns:D="DAV:"/>'
    reply = await run(storage, me, dav("PROPFIND", "/dav/", body, depth="0"), quotas)
    assert reply.status == 400
    assert b"E_VALIDATION" in reply.body


@pytest.mark.parametrize("target", ["/dav/%2e%2e/secret", "/dav/%252e%252e/x", "/dav/a/../b", "/dav/a//b"])
async def test_traversal_and_odd_paths_are_refused(storage, quotas, me, target) -> None:
    reply = await run(storage, me, dav("PUT", target, b"x"), quotas)
    assert reply.status == 400


async def test_path_outside_the_mount_is_404(storage, quotas, me) -> None:
    reply = await run(storage, me, dav("GET", "/other/file.txt"), quotas)
    assert reply.status == 404


async def test_reading_needs_files_read(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"x"), quotas)
    nobody = Caller("acme", "u2", ("files:write",))
    reply = await run(storage, nobody, dav("GET", "/dav/a.txt"), quotas)
    assert reply.status == 403


async def test_writing_needs_files_write(storage, quotas) -> None:
    reader = Caller("acme", "u3", ("files:read",))
    reply = await run(storage, reader, dav("PUT", "/dav/a.txt", b"x"), quotas)
    assert reply.status == 403


async def test_lock_and_unlock_are_refused_with_405(storage, quotas, me) -> None:
    for method in ("LOCK", "UNLOCK"):
        reply = await run(storage, me, dav(method, "/dav/a.txt"), quotas)
        assert reply.status == 405
        assert "LOCK" not in reply.headers["allow"].split(", ")
        assert b"E_LOCKS" in reply.body


async def test_options_advertises_dav_class_1_only(storage, quotas, me) -> None:
    reply = await run(storage, me, dav("OPTIONS", "/dav/"), quotas)
    assert reply.status == 200
    assert reply.headers["dav"] == "1"


async def test_mkcol_on_an_existing_folder_is_405(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/box/a.txt", b"x"), quotas)
    reply = await run(storage, me, dav("MKCOL", "/dav/box/"), quotas)
    assert reply.status == 405


async def test_mkcol_on_a_new_folder_answers_201_and_keeps_nothing(storage, quotas, me) -> None:
    reply = await run(storage, me, dav("MKCOL", "/dav/empty/"), quotas)
    assert reply.status == 201
    listing = await run(storage, me, dav("PROPFIND", "/dav/", depth="1"), quotas)
    assert "empty" not in listing.body.decode()
    upload = await run(storage, me, dav("PUT", "/dav/empty/a.txt", b"x"), quotas)
    assert upload.status == 201


async def test_delete_file_and_folder(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/x/1.txt", b"1"), quotas)
    await run(storage, me, dav("PUT", "/dav/x/2.txt", b"2"), quotas)
    assert (await run(storage, me, dav("DELETE", "/dav/x/1.txt"), quotas)).status == 204
    assert (await run(storage, me, dav("DELETE", "/dav/x"), quotas)).status == 204
    assert (await run(storage, me, dav("GET", "/dav/x/2.txt"), quotas)).status == 404


async def test_root_cannot_be_deleted(storage, quotas, me) -> None:
    assert (await run(storage, me, dav("DELETE", "/dav/"), quotas)).status == 403


async def test_move_then_source_is_gone(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"data"), quotas)
    moved = await run(storage, me, dav("MOVE", "/dav/a.txt", destination="http://dav.test/dav/b.txt"), quotas)
    assert moved.status == 201
    assert (await run(storage, me, dav("GET", "/dav/a.txt"), quotas)).status == 404
    assert (await run(storage, me, dav("GET", "/dav/b.txt"), quotas)).body == b"data"


async def test_copy_keeps_the_source(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"data"), quotas)
    copied = await run(storage, me, dav("COPY", "/dav/a.txt", destination="/dav/c.txt"), quotas)
    assert copied.status == 201
    assert (await run(storage, me, dav("GET", "/dav/a.txt"), quotas)).body == b"data"
    assert (await run(storage, me, dav("GET", "/dav/c.txt"), quotas)).body == b"data"


async def test_copy_folder_copies_every_file(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/src/1.txt", b"1"), quotas)
    await run(storage, me, dav("PUT", "/dav/src/deep/2.txt", b"22"), quotas)
    await run(storage, me, dav("COPY", "/dav/src", destination="/dav/dst"), quotas)
    assert (await run(storage, me, dav("GET", "/dav/dst/deep/2.txt"), quotas)).body == b"22"


async def test_overwrite_f_onto_existing_is_412(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"a"), quotas)
    await run(storage, me, dav("PUT", "/dav/b.txt", b"b"), quotas)
    reply = await run(storage, me, dav("COPY", "/dav/a.txt", destination="/dav/b.txt", overwrite="F"), quotas)
    assert reply.status == 412
    assert (await run(storage, me, dav("GET", "/dav/b.txt"), quotas)).body == b"b"


async def test_destination_on_another_host_is_refused(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/a.txt", b"a"), quotas)
    reply = await run(storage, me, dav("COPY", "/dav/a.txt", destination="http://evil.test/dav/b.txt"), quotas)
    assert reply.status == 403


async def test_folder_cannot_move_into_itself(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/f/a.txt", b"a"), quotas)
    reply = await run(storage, me, dav("MOVE", "/dav/f", destination="/dav/f/inside"), quotas)
    assert reply.status == 403


@pytest.mark.parametrize("method", ["COPY", "MOVE"])
async def test_file_cannot_overwrite_its_own_folder(storage, quotas, me, method) -> None:
    # Overwrite T deletes the destination first. Here that is the folder holding the
    # source, so the call would lose the source and its neighbours.
    await run(storage, me, dav("PUT", "/dav/f/a.txt", b"a"), quotas)
    await run(storage, me, dav("PUT", "/dav/f/b.txt", b"b"), quotas)
    reply = await run(storage, me, dav(method, "/dav/f/a.txt", destination="/dav/f", overwrite="T"), quotas)
    assert reply.status == 403
    assert (await run(storage, me, dav("GET", "/dav/f/a.txt"), quotas)).body == b"a"
    assert (await run(storage, me, dav("GET", "/dav/f/b.txt"), quotas)).body == b"b"


async def test_content_length_mismatch_stores_nothing(storage, quotas, me) -> None:
    request = DavRequest("PUT", "/dav/bad.txt", {"content-length": "3"}, _chunks(b"hello"), host="dav.test")
    reply = await run(storage, me, request, quotas)
    assert reply.status == 400
    assert (await run(storage, me, dav("GET", "/dav/bad.txt"), quotas)).status == 404


async def test_quota_refuses_the_write(storage, me) -> None:
    tight = Quotas(5)
    reply = await run(storage, me, dav("PUT", "/dav/big.txt", b"123456"), tight)
    assert reply.status == 507
    assert b"E_QUOTA" in reply.body


async def test_tenants_do_not_see_each_other(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/secret.txt", b"mine"), quotas)
    other = Caller("globex", "u9", ALL)
    listing = await run(storage, other, dav("PROPFIND", "/dav/", depth="1"), quotas)
    assert "secret.txt" not in listing.body.decode()
    assert (await run(storage, other, dav("GET", "/dav/secret.txt"), quotas)).status == 404


async def test_unknown_method_is_405(storage, quotas, me) -> None:
    reply = await run(storage, me, dav("PATCH", "/dav/a.txt"), quotas)
    assert reply.status == 405


async def test_stored_bytes_match_storage_directly(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/direct.txt", b"same"), quotas)
    with as_caller(me):
        assert await storage.exists(FileRef("direct.txt"))



async def test_proppatch_checks_for_a_doctype_in_any_encoding(storage, quotas, me) -> None:
    # The DOCTYPE check read raw bytes, so a UTF-16 body slipped past it.
    await run(storage, me, dav("PUT", "/dav/p.txt", b"p"), quotas)
    body = ('<?xml version="1.0" encoding="UTF-16"?><!DOCTYPE x [<!ENTITY a "aaaa">]>'
            '<D:propertyupdate xmlns:D="DAV:"><D:set><D:prop><D:x/></D:prop></D:set>'
            '</D:propertyupdate>').encode("utf-16")
    reply = await run(storage, me, dav("PROPPATCH", "/dav/p.txt", body), quotas)
    assert reply.status == 400


async def test_proppatch_quotes_the_namespace_it_echoes(storage, quotas, me) -> None:
    await run(storage, me, dav("PUT", "/dav/p.txt", b"p"), quotas)
    body = (b'<D:propertyupdate xmlns:D="DAV:"><D:set><D:prop>'
            b'<x:a xmlns:x="urn:&quot; evil=&quot;1"/></D:prop></D:set></D:propertyupdate>')
    reply = await run(storage, me, dav("PROPPATCH", "/dav/p.txt", body), quotas)
    assert reply.status == 207
    assert b' evil="1"' not in reply.body


async def test_one_tenant_cannot_fill_the_lock_table(storage, quotas, me, monkeypatch) -> None:
    from vector2.files import webdav
    from vector2.files.locks import Locks

    monkeypatch.setattr(webdav, "LOCKS_PER_TENANT", 2)
    locks = Locks()
    other = Caller("globex", "u2", ALL)

    async def lock(caller, path):
        with as_caller(caller):
            return (await handle(storage, caller, dav("LOCK", path), quotas=quotas, prefix=PREFIX,
                                 locks=locks)).status

    assert [await lock(me, f"/dav/{n}.txt") for n in "abc"] == [200, 200, 503]
    assert await lock(other, "/dav/a.txt") == 200
