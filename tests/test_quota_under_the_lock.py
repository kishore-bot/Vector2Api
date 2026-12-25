"""The size of a replaced file is read with the tenant's lock held."""

import asyncio

import pytest

from test_webdav import ALL, KEY, as_caller, dav, run
from files_memory import MemoryBackend
from vector2.core.unit import Caller
from vector2.files.quota import QuotaExceeded, Quotas
from vector2.files.resumable import Uploads
from vector2.files.settings import FilesSettings
from vector2.files.webdav import DavRequest
from vector2.storage import Storage, StorageSettings
from vector2.storage.port import FileRef

ME = Caller("acme", "u1", ALL)


async def mine(call):
    """`call` in a request of the tenant."""
    with as_caller(ME):
        return await call()


async def put(storage, *files):
    with as_caller(ME):
        for name, size in files:
            await storage.put(name, b"x" * size)


async def used(storage):
    with as_caller(ME):
        return sum([await storage.size(ref) for ref in await storage.list_files()])


async def during_another_write(storage, quotas, write, before, meanwhile):
    """Runs `write` while another write of the tenant holds the lock and stores `meanwhile`."""
    await put(storage, *before)
    async with quotas.guard(storage, "acme", 0):
        task = asyncio.create_task(write())
        await asyncio.sleep(0.05)
        await put(storage, *meanwhile)
    return await task


# `f` shrinks from 60 to 10 bytes and 80 more are stored, so 90 of 100 are used.
SHRUNK = {"before": [("f", 60)], "meanwhile": [("f", 10), ("g", 30), ("h", 50)]}


def make():
    return Storage(MemoryBackend(), StorageSettings(max_size=1024, signing_key=KEY)), Quotas(100)


async def test_webdav_put():
    storage, quotas = make()
    reply = await during_another_write(
        storage, quotas, lambda: run(storage, ME, dav("PUT", "/dav/f", b"y" * 60), quotas), **SHRUNK)
    assert reply.status == 507
    assert await used(storage) == 90


async def test_webdav_copy_onto_a_file():
    storage, quotas = make()
    copy = dav("COPY", "/dav/src", destination="/dav/f")
    reply = await during_another_write(storage, quotas, lambda: run(storage, ME, copy, quotas),
                                       before=[("src", 5), ("f", 60)], meanwhile=[("f", 1), ("h", 93)])
    assert reply.status == 507
    assert await used(storage) == 99


async def test_resumable_upload(tmp_path):
    storage, quotas = make()
    uploads = Uploads(tmp_path, FilesSettings(), quotas=quotas)

    async def body():
        yield b"y" * 60

    start = DavRequest("POST", "/uploads", {"upload-length": "60", "vector-path": "f"}, None, host="h")
    created = await mine(lambda: uploads.handle(storage, ME, start))
    assert created.status == 201
    patch = DavRequest("PATCH", created.headers["location"],
                       {"content-type": "application/offset+octet-stream", "upload-offset": "0"}, body(), host="h")
    reply = await during_another_write(storage, quotas, lambda: mine(lambda: uploads.handle(storage, ME, patch)),
                                       **SHRUNK)
    assert reply.status == 507
    assert await used(storage) == 90


async def test_a_move_sent_twice_does_not_delete_what_the_first_one_moved():
    storage, quotas = make()
    await put(storage, ("dir/a", 5))
    move = lambda: run(storage, ME, dav("MOVE", "/dav/dir", destination="/dav/new"), quotas)
    async with quotas.guard(storage, "acme", 0):
        first = asyncio.create_task(move())
        await asyncio.sleep(0.02)
        second = asyncio.create_task(move())
        await asyncio.sleep(0.02)
    assert [(await first).status, (await second).status] == [201, 404]
    with as_caller(ME):
        assert [ref.path for ref in await storage.list_files()] == ["new/a"]


async def test_no_overwrite_of_a_destination_that_appeared_while_waiting():
    storage, quotas = make()
    copy = dav("COPY", "/dav/src", destination="/dav/new", overwrite="F")
    reply = await during_another_write(storage, quotas, lambda: run(storage, ME, copy, quotas),
                                       before=[("src", 5)], meanwhile=[("new", 7)])
    assert reply.status == 412
    assert await used(storage) == 12
