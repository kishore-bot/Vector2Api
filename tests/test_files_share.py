"""File sharing and transfers over Storage: HTTP Range, share links with expiry
and permission, per-tenant quotas, and resumable uploads (tus 1.0.0 core).
Runs on the in-memory backend, so it works on every platform."""

import asyncio
import contextlib

import pytest

from files_memory import MemoryBackend
from vector2 import Forbidden, Invalid, Secret
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.files.http import RangeNotSatisfiable, Reply, parse_range, slice_stream
from vector2.files.quota import Quotas, QuotaExceeded, used_bytes
from vector2.files.resumable import Uploads
from vector2.files.settings import FilesSettings
from vector2.files.webdav import DavRequest
from vector2.storage import Storage, StorageSettings
from vector2.storage.port import FileRef

KEY = Secret("k" * 40)
NOW = 1_000_000.0


class Clock:
    def __init__(self, now: float = NOW):
        self.now = now

    def __call__(self) -> float:
        return self.now


@contextlib.contextmanager
def as_caller(caller: Caller):
    token = batch._request.set(batch._Request("test", caller, False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


async def collect(chunks) -> bytes:
    return b"".join([chunk async for chunk in chunks])


async def _chunks(data: bytes):
    for start in range(0, len(data), 4):
        yield data[start:start + 4]


@pytest.fixture
def clock() -> Clock:
    return Clock()


@pytest.fixture
def storage(clock: Clock) -> Storage:
    return Storage(MemoryBackend(), StorageSettings(max_size=4096, signing_key=KEY, max_link_seconds=3600),
                   clock=clock)


@pytest.fixture
def sharer() -> Caller:
    return Caller("acme", "u1", ("files:read", "files:write", "files:share"))


# HTTP Range

@pytest.mark.parametrize("header", [None, "", "items=0-1", "bytes=0-1,3-4", "bytes=abc", "bytes=-", "bytes=5-2"])
def test_ranges_this_module_does_not_serve_send_the_whole_file(header) -> None:
    assert parse_range(header, 10) is None


@pytest.mark.parametrize(("header", "expected"), [
    ("bytes=0-", (0, 9)),
    ("bytes=2-4", (2, 4)),
    ("bytes=2-100", (2, 9)),
    ("bytes=-4", (6, 9)),
    ("bytes=-20", (0, 9)),
    ("BYTES = 1 - 1", (1, 1)),
])
def test_satisfiable_ranges(header, expected) -> None:
    assert parse_range(header, 10) == expected


@pytest.mark.parametrize("header", ["bytes=10-", "bytes=-0"])
def test_unsatisfiable_ranges_raise(header) -> None:
    with pytest.raises(RangeNotSatisfiable):
        parse_range(header, 10)


def test_any_range_of_an_empty_file_is_unsatisfiable() -> None:
    with pytest.raises(RangeNotSatisfiable):
        parse_range("bytes=0-", 0)


async def test_slice_stream_crosses_chunk_borders() -> None:
    async def chunks():
        for part in (b"abc", b"def", b"ghi"):
            yield part

    assert await collect(slice_stream(chunks(), 2, 6)) == b"cdefg"


async def test_slice_stream_stops_early() -> None:
    async def chunks():
        yield b"abc"
        yield b"def"
        raise AssertionError("should not read past the range")

    assert await collect(slice_stream(chunks(), 0, 2)) == b"abc"


# Share links

async def test_share_opens_the_file_without_a_request(storage, sharer) -> None:
    with as_caller(sharer):
        await storage.put("docs/plan.txt", b"the plan")
        link = storage.share_link(FileRef("docs/plan.txt"), sharer, "10m")
    assert await collect(storage.open_share(link)) == b"the plan"


async def test_share_needs_the_share_permission(storage) -> None:
    reader = Caller("acme", "u2", ("files:read",))
    with as_caller(reader), pytest.raises(Forbidden):
        storage.share_link(FileRef("a.txt"), reader, "5m")


async def test_share_expires(storage, sharer, clock) -> None:
    with as_caller(sharer):
        await storage.put("a.txt", b"x")
        link = storage.share_link(FileRef("a.txt"), sharer, "60s")
    clock.now = NOW + 61
    with pytest.raises(Forbidden, match="expired"):
        storage.open_share(link)


async def test_share_cannot_be_changed(storage, sharer) -> None:
    with as_caller(sharer):
        await storage.put("a.txt", b"x")
        await storage.put("b.txt", b"y")
        link = storage.share_link(FileRef("a.txt"), sharer, "5m")
    forged = link.replace("p=a.txt", "p=b.txt")
    with pytest.raises(Forbidden):
        storage.open_share(forged)


async def test_share_and_signed_url_do_not_check_as_each_other(storage, sharer) -> None:
    with as_caller(sharer):
        await storage.put("a.txt", b"x")
        plain = storage.signed_url(FileRef("a.txt"), "5m")
        link = storage.share_link(FileRef("a.txt"), sharer, "5m")
    with pytest.raises(Forbidden):
        storage.open_share(plain)
    with pytest.raises(Forbidden):
        storage.open_link(link)


async def test_share_ttl_is_capped(storage, sharer) -> None:
    with as_caller(sharer):
        await storage.put("a.txt", b"x")
        with pytest.raises(Invalid):
            storage.share_link(FileRef("a.txt"), sharer, "2h")


# Quotas

async def test_quota_refuses_what_does_not_fit(storage, sharer) -> None:
    quotas = Quotas(10)
    with as_caller(sharer):
        await storage.put("a.txt", b"12345678")
        assert await used_bytes(storage) == 8
        async with quotas.guard(storage, "acme", 2):
            pass
        with pytest.raises(QuotaExceeded):
            async with quotas.guard(storage, "acme", 3):
                pass


async def test_quota_lets_a_shrinking_replace_through(storage, sharer) -> None:
    quotas = Quotas(4)
    with as_caller(sharer):
        await storage.put("a.txt", b"1234")
        async with quotas.guard(storage, "acme", -2):
            await storage.put("a.txt", b"12")


def test_quota_limit_must_be_positive() -> None:
    with pytest.raises(ValueError):
        Quotas(0)


# Resumable uploads (tus 1.0.0 core)

def _req(method: str, target: str, body: bytes | None = None, **headers: str) -> DavRequest:
    names = {key.replace("_", "-").lower(): value for key, value in headers.items()}
    stream = None
    if body is not None:
        stream = _chunks(body)
    return DavRequest(method, target, names, stream)


async def _run_upload(uploads: Uploads, storage, caller: Caller, request: DavRequest) -> Reply:
    with as_caller(caller):
        return await uploads.handle(storage, caller, request)


async def test_resumable_upload_in_two_parts(storage, sharer, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(), quotas=Quotas(10_000))
    created = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="5", vector_path="up/a.bin"))
    assert created.status == 201
    location = created.headers["location"]

    head = await _run_upload(uploads, storage, sharer, _req("HEAD", location, tus_resumable="1.0.0"))
    assert head.headers["upload-offset"] == "0"

    part = await _run_upload(uploads, storage, sharer, _req(
        "PATCH", location, b"abc", tus_resumable="1.0.0", upload_offset="0",
        content_type="application/offset+octet-stream"))
    assert part.status == 204
    assert part.headers["upload-offset"] == "3"

    stale = await _run_upload(uploads, storage, sharer, _req(
        "PATCH", location, b"zz", tus_resumable="1.0.0", upload_offset="0",
        content_type="application/offset+octet-stream"))
    assert stale.status == 409
    assert stale.headers["upload-offset"] == "3"

    done = await _run_upload(uploads, storage, sharer, _req(
        "PATCH", location, b"de", tus_resumable="1.0.0", upload_offset="3",
        content_type="application/offset+octet-stream"))
    assert done.status == 204
    assert done.headers["vector-path"] == "up/a.bin"
    with as_caller(sharer):
        assert await collect(storage.open(FileRef("up/a.bin"))) == b"abcde"
    assert list((tmp_path / "staged").iterdir()) == []


async def test_resumable_upload_belongs_to_one_tenant(storage, sharer, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(), quotas=Quotas(10_000))
    created = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="3", vector_path="x.bin"))
    other = Caller("globex", "u9", ("files:write",))
    reply = await _run_upload(uploads, storage, other, _req(
        "HEAD", created.headers["location"], tus_resumable="1.0.0"))
    assert reply.status == 404


async def test_resumable_upload_size_is_capped(storage, sharer, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(upload_max_bytes=4), quotas=Quotas(10_000))
    reply = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="5", vector_path="x.bin"))
    assert reply.status == 413
    assert b"E_TOO_LARGE" in reply.body


async def test_resumable_upload_needs_files_write(storage, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(), quotas=Quotas(10_000))
    reader = Caller("acme", "u4", ("files:read",))
    reply = await _run_upload(uploads, storage, reader, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="3", vector_path="x.bin"))
    assert reply.status == 403


async def test_resumable_upload_reserves_quota_when_created(storage, sharer, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(), quotas=Quotas(10))
    first = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="6", vector_path="a.bin"))
    assert first.status == 201
    second = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="6", vector_path="b.bin"))
    assert second.status == 507
    assert b"E_QUOTA" in second.body


async def test_resumable_upload_refuses_a_wrong_tus_version(storage, sharer, tmp_path) -> None:
    uploads = Uploads(tmp_path / "staged", FilesSettings(), quotas=Quotas(10_000))
    reply = await _run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="0.2.0", upload_length="3", vector_path="x.bin"))
    assert reply.status == 412


class _SlowList(MemoryBackend):
    """Listing waits once, as a cloud provider does, so parallel requests interleave."""

    async def files(self, folder, limit):
        await asyncio.sleep(0.01)
        return await super().files(folder, limit)


@pytest.mark.parametrize(("settings", "quota", "allowed"), [
    (FilesSettings(uploads_per_tenant=2), 10_000, 2),  # the open upload limit
    (FilesSettings(), 10, 1),  # the quota: each upload reserves 6 of 10 bytes
])
async def test_parallel_upload_starts_cannot_pass_the_limits(settings, quota, allowed, sharer, tmp_path) -> None:
    storage = Storage(_SlowList(), StorageSettings(max_size=4096, signing_key=KEY, max_link_seconds=3600))
    uploads = Uploads(tmp_path / "staged", settings, quotas=Quotas(quota))
    replies = await asyncio.gather(*(_run_upload(uploads, storage, sharer, _req(
        "POST", "/uploads", tus_resumable="1.0.0", upload_length="6", vector_path=f"p{i}.bin"))
        for i in range(8)))
    assert sum(reply.status == 201 for reply in replies) == allowed
