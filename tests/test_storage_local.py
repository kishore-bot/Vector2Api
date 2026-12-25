"""Local file storage: paths, symlinks, tenant isolation, size limits and signed
links. Local storage needs a system with dir_fd support, so Windows is skipped."""

import contextlib
import os
import re
import sys
from pathlib import Path

import pytest

from vector2 import App, Forbidden, Invalid, NotFound, Reply, Request, Secret, StartupError, command, query, raw, unit
from vector2.data import batch
from vector2.core.unit import Caller
from vector2.storage import FileRef, Storage, StorageSettings, TooLarge
from vector2.storage.local import LocalBackend
from vector2.storage.paths import clean_path, tenant_folder
from vector2.testing import TestApp

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="local storage needs dir_fd (Linux)")

KEY = Secret("k" * 40)
BLUE, GREEN = "blue", "green"


@contextlib.contextmanager
def as_tenant(name: str):
    """A request of this tenant, as a database route makes one. Tests only."""
    token = batch._request.set(batch._Request("test", Caller(name), False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


class Clock:
    def __init__(self, now: float = 1_000_000.0):
        self.now = now

    def __call__(self) -> float:
        return self.now


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def root(tmp_path: Path) -> Path:
    return tmp_path / "files"


@pytest.fixture
def storage(root: Path, clock: Clock) -> Storage:
    settings = StorageSettings(max_size=64, signing_key=KEY, max_link_seconds=3600)
    return Storage(LocalBackend(root), settings, clock=clock)


async def collect(chunks) -> bytes:
    return b"".join([chunk async for chunk in chunks])


async def test_put_get_list_delete(storage: Storage) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("farms/cow.txt", b"moo")
        assert ref == FileRef("farms/cow.txt")
        assert await storage.get(ref) == b"moo"
        assert await storage.size(ref) == 3
        assert await storage.exists(ref)
        assert await storage.list_files("farms") == [ref]
        assert await storage.list_files() == [ref]
        await storage.delete(ref)
        assert not await storage.exists(ref)
        with pytest.raises(NotFound):
            await storage.get(ref)
        with pytest.raises(NotFound):
            await storage.delete(ref)


async def test_streams_in_chunks(storage: Storage) -> None:
    async def parts():
        yield b"ab"
        yield b"cd"

    with as_tenant(BLUE):
        ref = await storage.put("stream.bin", parts())
        assert await collect(storage.open(ref)) == b"abcd"
        assert await storage.put("list.bin", [b"x", b"y"]) == FileRef("list.bin")
        assert await storage.get(FileRef("list.bin")) == b"xy"
        with pytest.raises(Invalid, match="must be bytes"):
            await storage.put("bad.bin", ["text"])


async def test_size_limit_stores_nothing(storage: Storage, root: Path) -> None:
    with as_tenant(BLUE):
        with pytest.raises(TooLarge):
            await storage.put("big.bin", b"x" * 65)
        assert not await storage.exists(FileRef("big.bin"))
    folder = root / tenant_folder(BLUE)
    assert not [p for p in folder.iterdir() if p.name.startswith(".upload-")]


async def test_overwrite_replaces_the_file(storage: Storage) -> None:
    with as_tenant(BLUE):
        await storage.put("note.txt", b"first")
        await storage.put("note.txt", b"second")
        assert await storage.get(FileRef("note.txt")) == b"second"


@pytest.mark.parametrize(
    "path",
    [
        "", "/etc/passwd", "../outside", "a/../b", "a/./b", "a//b", "a/", "a\\b", "C:x",
        "a\0b", ".hidden", "..", ".", "x" * 600, "name with space", "bad\nname", "é.txt",
    ],
)
async def test_path_attacks_are_refused(storage: Storage, path: str) -> None:
    with as_tenant(BLUE):
        with pytest.raises(Invalid):
            await storage.put(path, b"x")
        with pytest.raises(Invalid):
            clean_path(path)


async def test_tenants_do_not_see_each_other(storage: Storage) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("shared-name.txt", b"blue data")
    with as_tenant(GREEN):
        assert not await storage.exists(ref)
        with pytest.raises(NotFound):
            await storage.get(ref)
        assert await storage.list_files() == []
        await storage.put("shared-name.txt", b"green data")
    with as_tenant(BLUE):
        assert await storage.get(ref) == b"blue data"


async def test_tenant_name_is_hashed_into_one_folder(storage: Storage, root: Path) -> None:
    odd = "../../etc/passwd\x00 tenant"
    with as_tenant(odd):
        await storage.put("a.txt", b"x")
    assert [entry.name for entry in root.iterdir()] == [tenant_folder(odd)]


async def test_no_request_means_no_files(storage: Storage) -> None:
    with pytest.raises(Forbidden):
        await storage.put("a.txt", b"x")


async def test_a_link_inside_the_folder_is_refused(storage: Storage, root: Path, tmp_path: Path) -> None:
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "secret.txt").write_bytes(b"secret")
    with as_tenant(BLUE):
        await storage.put("keep.txt", b"x")
    folder = root / tenant_folder(BLUE)
    os.symlink(outside, folder / "farm")
    os.symlink(outside / "secret.txt", folder / "file.txt")
    with as_tenant(BLUE):
        # A link on the way is refused (ELOOP) and never followed.
        with pytest.raises((Forbidden, Invalid)):
            await storage.put("farm/planted.txt", b"x")
        with pytest.raises((Forbidden, NotFound)):
            await storage.get(FileRef("farm/secret.txt"))
        with pytest.raises((Forbidden, NotFound)):
            await storage.get(FileRef("file.txt"))
        with pytest.raises(NotFound):
            await storage.size(FileRef("file.txt"))
        assert await storage.list_files() == [FileRef("keep.txt")]
        await storage.delete(FileRef("file.txt"))
    assert (outside / "secret.txt").read_bytes() == b"secret"
    assert not (outside / "planted.txt").exists()


async def test_a_file_where_a_folder_belongs_is_refused(storage: Storage) -> None:
    with as_tenant(BLUE):
        await storage.put("docs", b"a file, not a folder")
        with pytest.raises(Invalid):
            await storage.put("docs/inside.txt", b"x")


def test_missing_signing_key_is_a_startup_error(root: Path, clock: Clock) -> None:
    unsigned = Storage(LocalBackend(root), StorageSettings(), clock=clock)
    with as_tenant(BLUE):
        with pytest.raises(StartupError, match="signing_key"):
            unsigned.signed_url(FileRef("a.txt"))


async def test_signed_link_opens_until_it_expires(storage: Storage, clock: Clock) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("photos/cow.jpg", b"jpeg")
        link = storage.signed_url(ref, expires="10m")
    assert await collect(storage.open_link(link)) == b"jpeg"
    clock.now += 599
    assert await collect(storage.open_link(link)) == b"jpeg"
    clock.now += 1  # exactly at the expiry time
    with pytest.raises(Forbidden, match="expired"):
        storage.open_link(link)


async def test_forged_or_changed_links_are_refused(storage: Storage) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("a.txt", b"hello")
        link = storage.signed_url(ref, expires="5m")
    signature = link.rsplit("s=", 1)[1]
    flipped = ("0" if signature[0] != "0" else "1") + signature[1:]
    forged = [
        link.replace(signature, flipped),
        re.sub(r"e=\d+", "e=1999999", link),
        link.replace("p=a.txt", "p=b.txt"),
        link.replace("/files?", "/other?"),
        link.replace("s=", "x="),
        link + "&extra=1",
        link.split("?")[0],
        "https://evil.example" + link,
    ]
    for item in forged:
        with pytest.raises(Forbidden):
            storage.open_link(item)


async def test_link_cannot_move_to_another_tenant(storage: Storage) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("a.txt", b"blue")
        link = storage.signed_url(ref, expires="5m")
    with as_tenant(GREEN):
        await storage.put("a.txt", b"green")
    other = tenant_folder(GREEN)
    swapped = link.replace(f"t={tenant_folder(BLUE)}", f"t={other}")
    with pytest.raises(Forbidden):
        storage.open_link(swapped)


async def test_link_lifetime_is_capped(storage: Storage) -> None:
    with as_tenant(BLUE):
        ref = await storage.put("a.txt", b"x")
        for expires in ("0s", "2h", "-1s", "soon"):
            with pytest.raises(Invalid):
                storage.signed_url(ref, expires=expires)


def test_settings_refuse_bad_values() -> None:
    with pytest.raises(ValueError, match="provider must be one of"):
        StorageSettings(provider="ftp")
    with pytest.raises(ValueError, match="needs the bucket"):
        StorageSettings(provider="s3")
    with pytest.raises(ValueError, match="inside the project"):
        StorageSettings(path="../files")
    with pytest.raises(ValueError, match="inside the project"):
        StorageSettings(path="/var/files")
    with pytest.raises(ValueError, match="at least 32"):
        StorageSettings(signing_key=Secret("short"))
    with pytest.raises(ValueError, match="link_prefix"):
        StorageSettings(link_prefix="files")


async def test_a_route_without_a_database_uses_the_files_of_its_tenant(root: Path, clock: Clock) -> None:
    @unit
    class Photos:
        files: Storage

        @command(path="/", allow="photos")
        async def add(self, name: str) -> FileRef:
            return await self.files.put(name, b"cow")

        @query(path="/", allow="photos")
        async def names(self) -> list[FileRef]:
            return await self.files.list_files()

        @raw("GET", "/raw", allow="photos")
        async def plain(self, request: Request) -> Reply:
            return Reply(200, (), await self.files.get(FileRef(request.query)))

    files = Storage(LocalBackend(root), StorageSettings(), clock=clock)
    tokens = {name: Caller(name, name, ("photos",)) for name in (BLUE, GREEN)}
    async with TestApp(App(Photos, provide=[files], tokens=tokens)) as test:
        assert (await test.call("photos.add", {"name": "a.jpg"}, token=BLUE)).json == {"path": "a.jpg"}
        assert (await test.call("photos.names", token=BLUE)).json == [{"path": "a.jpg"}]
        assert (await test.call("photos.names", token=GREEN)).json == []
        blue = [("authorization", f"Bearer {BLUE}")]
        assert (await test.request("GET", "/photos/raw?a.jpg", headers=blue)).body == b"cow"
