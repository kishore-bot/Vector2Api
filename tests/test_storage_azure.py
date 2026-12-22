"""Azure Blob Storage: unit tests with an in-memory container (no network, no
SDK needed), plus an integration test that runs only when an Azurite emulator
is given:

    VECTOR_TEST_AZURE_ENDPOINT=http://127.0.0.1:10000/devstoreaccount1
    VECTOR_TEST_AZURE_CONTAINER=vector-test
    VECTOR_TEST_AZURE_KEY=<the emulator's well-known account key>
    (and azure-storage-blob installed)
"""

import importlib.util
import os
import uuid
from pathlib import Path

import pytest

from vector2 import Invalid, NotFound, Secret, StartupError
from vector2.storage import cloud
from vector2.storage.api import open_storage
from vector2.storage.azure import AzureBackend
from vector2.storage.settings import StorageSettings

KEY = ("tenant1", "farms", "cow.jpg")
ACCOUNT = "https://acct.blob.core.windows.net"


class FakeMissing(Exception):
    status_code = 404


class FakeDownload:
    def __init__(self, data: bytes):
        self._data = data

    def chunks(self):
        for start in range(0, len(self._data), 4096):
            yield self._data[start : start + 4096]


class FakeBlobClient:
    def __init__(self, container: "FakeContainer", name: str):
        self.container = container
        self.name = name
        self.url = f"{ACCOUNT}/{container.container_name}/{name}"

    def stage_block(self, *, block_id: str, data: bytes) -> None:
        self.container.staged.setdefault(self.name, {})[block_id] = bytes(data)

    def commit_block_list(self, block_list: list[str]) -> None:
        blocks = self.container.staged.pop(self.name)
        self.container.blobs[self.name] = b"".join(blocks[block_id] for block_id in block_list)

    def upload_blob(self, data: bytes, overwrite: bool = False) -> None:
        self.container.blobs[self.name] = bytes(data)

    def _data(self) -> bytes:
        if self.name not in self.container.blobs:
            raise FakeMissing("BlobNotFound")
        return self.container.blobs[self.name]

    def download_blob(self) -> FakeDownload:
        return FakeDownload(self._data())

    def get_blob_properties(self):
        return type("Props", (), {"size": len(self._data())})()

    def delete_blob(self) -> None:
        self._data()
        del self.container.blobs[self.name]


class FakeBlob:
    def __init__(self, name: str):
        self.name = name


class FakeContainer:
    account_name = "acct"
    container_name = "vector-test"

    def __init__(self):
        self.blobs: dict[str, bytes] = {}
        self.staged: dict[str, dict[str, bytes]] = {}

    def get_blob_client(self, name: str) -> FakeBlobClient:
        return FakeBlobClient(self, name)

    def list_blobs(self, name_starts_with: str):
        return [FakeBlob(name) for name in sorted(self.blobs) if name.startswith(name_starts_with)]


def settings(**changes) -> StorageSettings:
    base = {"provider": "azure", "bucket": "vector-test", "prefix": "vector", "endpoint": ACCOUNT}
    base.update(changes)
    return StorageSettings(**base)


async def put(backend: AzureBackend, key, data: bytes) -> None:
    writer = await backend.begin(key)
    try:
        await writer.write(data)
        await writer.commit()
    except BaseException:
        await writer.abort()
        raise


async def read_all(backend: AzureBackend, key) -> bytes:
    return b"".join([chunk async for chunk in backend.read(key)])


async def test_round_trip_in_blocks_under_the_prefix() -> None:
    container = FakeContainer()
    backend = AzureBackend(settings(), container=container)
    data = b"z" * (cloud.PART * 2 + 9)
    await put(backend, KEY, data)
    assert container.blobs == {"vector/tenant1/farms/cow.jpg": data}
    assert container.staged == {}
    assert await read_all(backend, KEY) == data
    assert await backend.size(KEY) == len(data)


async def test_empty_file_is_written() -> None:
    container = FakeContainer()
    backend = AzureBackend(settings(), container=container)
    await put(backend, KEY, b"")
    assert await backend.size(KEY) == 0


async def test_abort_commits_nothing() -> None:
    container = FakeContainer()
    backend = AzureBackend(settings(), container=container)
    writer = await backend.begin(KEY)
    await writer.write(b"partial")
    await writer.abort()
    assert container.blobs == {}


async def test_missing_file_delete_and_listing() -> None:
    container = FakeContainer()
    backend = AzureBackend(settings(), container=container)
    with pytest.raises(NotFound):
        await read_all(backend, KEY)
    with pytest.raises(NotFound):
        await backend.delete(KEY)
    assert await backend.size(KEY) is None
    await put(backend, KEY, b"a")
    await put(backend, ("tenant2", "farms", "cow.jpg"), b"b")
    assert await backend.files(("tenant1", "farms"), 10) == [KEY]
    with pytest.raises(Invalid):
        await backend.files(("tenant1",), 0)


def test_sas_credential_gives_no_native_link() -> None:
    sas = Secret("sv=2024-01-01&ss=b&sig=abc")
    backend = AzureBackend(settings(credential=sas), container=FakeContainer())
    assert backend.native_link(KEY, 60) is None


def test_settings_need_the_account_address() -> None:
    with pytest.raises(ValueError, match="endpoint"):
        StorageSettings(provider="azure", bucket="vector-test")
    with pytest.raises(ValueError, match="does not apply"):
        settings(region="eastus")


def test_release_refuses_a_plain_http_endpoint(tmp_path: Path) -> None:
    with pytest.raises(StartupError, match="plain http"):
        open_storage(settings(endpoint="http://127.0.0.1:10000/devstoreaccount1"), tmp_path, flavor="release")


def test_missing_sdk_is_a_startup_error() -> None:
    if importlib.util.find_spec("azure.storage.blob") is not None:
        pytest.skip("azure-storage-blob is installed here")
    with pytest.raises(StartupError, match=r"vector2\[azure\]"):
        AzureBackend(settings())


needs_azurite = pytest.mark.skipif(
    not (os.environ.get("VECTOR_TEST_AZURE_ENDPOINT") and os.environ.get("VECTOR_TEST_AZURE_CONTAINER"))
    or importlib.util.find_spec("azure.storage.blob") is None,
    reason="needs azure-storage-blob and the VECTOR_TEST_AZURE_* variables (an Azurite emulator)",
)


@needs_azurite
async def test_azurite_round_trip() -> None:
    real = StorageSettings(
        provider="azure",
        bucket=os.environ["VECTOR_TEST_AZURE_CONTAINER"],
        prefix=f"vector-test-{uuid.uuid4().hex[:12]}",
        endpoint=os.environ["VECTOR_TEST_AZURE_ENDPOINT"],
        credential=Secret(os.environ["VECTOR_TEST_AZURE_KEY"]),
    )
    backend = AzureBackend(real)
    try:
        await put(backend, KEY, b"azurite" * 1000)
        assert await read_all(backend, KEY) == b"azurite" * 1000
        assert await backend.files(("tenant1",), 10) == [KEY]
    finally:
        for key in await backend.files(("tenant1",), 100):
            await backend.delete(key)
