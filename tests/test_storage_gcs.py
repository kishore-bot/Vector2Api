"""Google Cloud Storage: unit tests with an in-memory bucket (no network, no SDK
needed), plus an integration test that runs only when a fake-gcs-server or
other GCS emulator is given:

    VECTOR_TEST_GCS_ENDPOINT=http://localhost:4443  VECTOR_TEST_GCS_BUCKET=vector-test
    (and google-cloud-storage installed; the emulator needs no credentials)
"""

import importlib.util
import io
import os
import uuid
from pathlib import Path

import pytest

from vector2 import Invalid, NotFound, Secret, StartupError
from vector2.storage import cloud
from vector2.storage.api import open_storage
from vector2.storage.gcs import GCSBackend
from vector2.storage.settings import StorageSettings

KEY = ("tenant1", "farms", "cow.jpg")


def _installed(name: str) -> bool:
    try:
        return importlib.util.find_spec(name) is not None
    except ModuleNotFoundError:
        return False


needs_gcs = pytest.mark.skipif(not _installed("google.cloud.storage"), reason="the gcs extra is not installed")


class FakeBlob:
    def __init__(self, bucket: "FakeBucket", name: str):
        self.bucket = bucket
        self.name = name

    @property
    def size(self) -> int:
        return len(self.bucket.data[self.name])

    def upload_from_file(self, file, rewind: bool = False) -> None:
        self.bucket.data[self.name] = file.read()

    def open(self, mode: str):
        assert mode == "rb"
        return io.BytesIO(self.bucket.data[self.name])

    def delete(self) -> None:
        self.bucket.data.pop(self.name)

    def generate_signed_url(self, *, version: str, expiration, method: str) -> str:
        return f"https://gcs.example/{self.name}?v={version}&ttl={int(expiration.total_seconds())}"


class FakeBucket:
    def __init__(self):
        self.data: dict[str, bytes] = {}

    def get_blob(self, name: str):
        return FakeBlob(self, name) if name in self.data else None

    def blob(self, name: str) -> FakeBlob:
        return FakeBlob(self, name)

    def list_blobs(self, prefix: str):
        return [FakeBlob(self, name) for name in sorted(self.data) if name.startswith(prefix)]


def settings(**changes) -> StorageSettings:
    base = {"provider": "gcs", "bucket": "shop", "prefix": "vector"}
    base.update(changes)
    return StorageSettings(**base)


async def put(backend: GCSBackend, key, data: bytes) -> None:
    writer = await backend.begin(key)
    try:
        await writer.write(data)
        await writer.commit()
    except BaseException:
        await writer.abort()
        raise


async def read_all(backend: GCSBackend, key) -> bytes:
    return b"".join([chunk async for chunk in backend.read(key)])


@needs_gcs
async def test_round_trip_under_the_prefix() -> None:
    bucket = FakeBucket()
    backend = GCSBackend(settings(), bucket=bucket)
    data = b"g" * (cloud.PART + 10)  # bigger than the memory part, so the spool goes to disk
    await put(backend, KEY, data)
    assert bucket.data == {"vector/tenant1/farms/cow.jpg": data}
    assert await read_all(backend, KEY) == data
    assert await backend.size(KEY) == len(data)


@needs_gcs
async def test_abort_sends_nothing() -> None:
    bucket = FakeBucket()
    backend = GCSBackend(settings(), bucket=bucket)
    writer = await backend.begin(KEY)
    await writer.write(b"never sent")
    await writer.abort()
    assert bucket.data == {}


@needs_gcs
async def test_missing_file_and_delete() -> None:
    backend = GCSBackend(settings(), bucket=FakeBucket())
    with pytest.raises(NotFound):
        await read_all(backend, KEY)
    with pytest.raises(NotFound):
        await backend.delete(KEY)
    assert await backend.size(KEY) is None


@needs_gcs
async def test_listing_skips_other_tenants_and_hidden_names() -> None:
    bucket = FakeBucket()
    backend = GCSBackend(settings(), bucket=bucket)
    await put(backend, ("tenant1", "farms", "cow.jpg"), b"a")
    await put(backend, ("tenant2", "farms", "cow.jpg"), b"b")
    bucket.data["vector/tenant1/farms/.hidden"] = b"c"
    assert await backend.files(("tenant1", "farms"), 10) == [KEY]
    with pytest.raises(Invalid):
        await backend.files(("tenant1",), 0)


@needs_gcs
def test_native_link_is_signed_by_the_provider() -> None:
    backend = GCSBackend(settings(), bucket=FakeBucket())
    assert backend.native_link(KEY, 120) == "https://gcs.example/vector/tenant1/farms/cow.jpg?v=v4&ttl=120"


def test_settings_check_the_gcs_fields() -> None:
    with pytest.raises(ValueError, match="bucket"):
        StorageSettings(provider="gcs")
    with pytest.raises(ValueError, match="does not apply"):
        settings(access_key=Secret("A" * 16), secret_key=Secret("B" * 16))
    assert settings(credential=Secret("{}")).credential is not None


def test_release_refuses_a_plain_http_endpoint(tmp_path: Path) -> None:
    with pytest.raises(StartupError, match="plain http"):
        open_storage(settings(endpoint="http://gcs.internal:4443"), tmp_path, flavor="uat")


def test_missing_sdk_is_a_startup_error() -> None:
    if cloud.has_module("google.cloud.storage"):
        pytest.skip("google-cloud-storage is installed here")
    with pytest.raises(StartupError, match=r"vector2api\[gcs\]"):
        GCSBackend(settings())


needs_emulator = pytest.mark.skipif(
    not (os.environ.get("VECTOR_TEST_GCS_ENDPOINT") and os.environ.get("VECTOR_TEST_GCS_BUCKET"))
    or not cloud.has_module("google.cloud.storage"),
    reason="needs google-cloud-storage and the VECTOR_TEST_GCS_* variables (an emulator)",
)


@needs_emulator
async def test_emulator_round_trip() -> None:
    from google.auth.credentials import AnonymousCredentials
    from google.cloud import storage

    client = storage.Client(
        credentials=AnonymousCredentials(),
        project="test",
        client_options={"api_endpoint": os.environ["VECTOR_TEST_GCS_ENDPOINT"]},
    )
    bucket = client.bucket(os.environ["VECTOR_TEST_GCS_BUCKET"])
    backend = GCSBackend(settings(prefix=f"vector-test-{uuid.uuid4().hex[:12]}"), bucket=bucket)
    try:
        await put(backend, KEY, b"emulated")
        assert await read_all(backend, KEY) == b"emulated"
        assert await backend.files(("tenant1",), 10) == [KEY]
    finally:
        for key in await backend.files(("tenant1",), 100):
            await backend.delete(key)
