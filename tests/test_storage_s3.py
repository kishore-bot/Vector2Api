"""S3 storage: unit tests with an in-memory client (no network, no boto3 needed),
plus integration tests that run only when a MinIO or S3-compatible endpoint is
given in the environment:

    VECTOR_TEST_S3_ENDPOINT=http://localhost:9000  VECTOR_TEST_S3_BUCKET=vector-test
    VECTOR_TEST_S3_ACCESS_KEY=...  VECTOR_TEST_S3_SECRET_KEY=...   (and boto3 installed)
"""

import io
import itertools
import os
import uuid
from pathlib import Path

import pytest

from vector2 import Invalid, NotFound, Secret, StartupError
from vector2.storage import cloud
from vector2.storage.api import open_storage
from vector2.storage.s3 import S3Backend
from vector2.storage.settings import StorageSettings

KEY = ("tenant1", "farms", "cow.jpg")


class FakeMissing(Exception):
    response = {"Error": {"Code": "NoSuchKey"}, "ResponseMetadata": {"HTTPStatusCode": 404}}


class FakePaginator:
    def __init__(self, client: "FakeS3"):
        self.client = client

    def paginate(self, *, Bucket: str, Prefix: str):
        keys = sorted(k for k in self.client.objects if k.startswith(Prefix))
        yield {"Contents": [{"Key": k} for k in keys]}
        yield {}


class FakeS3:
    """The few boto3 calls the backend makes, kept in memory."""

    def __init__(self):
        self.objects: dict[str, bytes] = {}
        self.uploads: dict[str, dict] = {}
        self.calls: list[str] = []
        self._ids = itertools.count(1)

    def put_object(self, *, Bucket, Key, Body):
        self.calls.append("put")
        self.objects[Key] = bytes(Body)

    def head_object(self, *, Bucket, Key):
        if Key not in self.objects:
            raise FakeMissing()
        return {"ContentLength": len(self.objects[Key])}

    def get_object(self, *, Bucket, Key):
        if Key not in self.objects:
            raise FakeMissing()
        return {"Body": io.BytesIO(self.objects[Key])}

    def delete_object(self, *, Bucket, Key):
        self.objects.pop(Key, None)

    def create_multipart_upload(self, *, Bucket, Key):
        self.calls.append("create")
        upload_id = f"upload-{next(self._ids)}"
        self.uploads[upload_id] = {"key": Key, "parts": {}}
        return {"UploadId": upload_id}

    def upload_part(self, *, Bucket, Key, UploadId, PartNumber, Body):
        self.calls.append("part")
        self.uploads[UploadId]["parts"][PartNumber] = bytes(Body)
        return {"ETag": f"etag-{PartNumber}"}

    def complete_multipart_upload(self, *, Bucket, Key, UploadId, MultipartUpload):
        self.calls.append("complete")
        upload = self.uploads.pop(UploadId)
        self.objects[Key] = b"".join(upload["parts"][p["PartNumber"]] for p in MultipartUpload["Parts"])

    def abort_multipart_upload(self, *, Bucket, Key, UploadId):
        self.calls.append("abort")
        self.uploads.pop(UploadId, None)

    def get_paginator(self, name: str):
        assert name == "list_objects_v2"
        return FakePaginator(self)

    def generate_presigned_url(self, operation, Params, ExpiresIn):
        return f"https://signed.example/{Params['Key']}?ttl={ExpiresIn}"


def settings(**changes) -> StorageSettings:
    base = {"provider": "s3", "bucket": "shop", "prefix": "vector"}
    base.update(changes)
    return StorageSettings(**base)


def backend_with(client: FakeS3) -> S3Backend:
    return S3Backend(settings(), client=client)


async def put(backend: S3Backend, key, data: bytes) -> None:
    writer = await backend.begin(key)
    try:
        await writer.write(data)
        await writer.commit()
    except BaseException:
        await writer.abort()
        raise


async def read_all(backend: S3Backend, key) -> bytes:
    return b"".join([chunk async for chunk in backend.read(key)])


async def test_small_file_is_one_put() -> None:
    client = FakeS3()
    backend = backend_with(client)
    await put(backend, KEY, b"hello")
    assert client.calls == ["put"]
    assert client.objects == {"vector/tenant1/farms/cow.jpg": b"hello"}


async def test_big_file_is_multipart_and_round_trips() -> None:
    client = FakeS3()
    backend = backend_with(client)
    data = b"b" * (cloud.PART * 2 + 5)  # two full parts and a short last part
    await put(backend, KEY, data)
    assert client.calls == ["create", "part", "part", "part", "complete"]
    assert client.uploads == {}
    assert await read_all(backend, KEY) == data


async def test_abort_leaves_nothing_behind() -> None:
    client = FakeS3()
    backend = backend_with(client)
    writer = await backend.begin(KEY)
    await writer.write(b"x" * (cloud.PART + 1))
    await writer.abort()
    assert client.objects == {}
    assert client.uploads == {}
    assert client.calls[-1] == "abort"


async def test_missing_file_raises_not_found() -> None:
    backend = backend_with(FakeS3())
    with pytest.raises(NotFound):
        await read_all(backend, KEY)
    assert await backend.size(KEY) is None
    with pytest.raises(NotFound):
        await backend.delete(KEY)


async def test_size_and_delete() -> None:
    backend = backend_with(FakeS3())
    await put(backend, KEY, b"12345")
    assert await backend.size(KEY) == 5
    await backend.delete(KEY)
    assert await backend.size(KEY) is None


async def test_listing_stays_in_the_folder_and_skips_hidden_names() -> None:
    client = FakeS3()
    backend = backend_with(client)
    await put(backend, ("tenant1", "farms", "cow.jpg"), b"a")
    await put(backend, ("tenant1", "farms", "pig.jpg"), b"b")
    await put(backend, ("tenant1", "other.txt"), b"c")
    await put(backend, ("tenant2", "farms", "cow.jpg"), b"d")
    client.objects["vector/tenant1/farms/.hidden"] = b"e"
    found = await backend.files(("tenant1", "farms"), 10)
    assert sorted(found) == [("tenant1", "farms", "cow.jpg"), ("tenant1", "farms", "pig.jpg")]


async def test_listing_past_the_limit_is_refused() -> None:
    backend = backend_with(FakeS3())
    for name in ("a", "b", "c"):
        await put(backend, ("tenant1", name), b"x")
    with pytest.raises(Invalid):
        await backend.files(("tenant1",), 2)


async def test_native_link_is_the_provider_signature() -> None:
    backend = backend_with(FakeS3())
    assert backend.native_link(KEY, 60) == "https://signed.example/vector/tenant1/farms/cow.jpg?ttl=60"


def test_signed_url_is_the_provider_link_inside_the_tenant_folder() -> None:
    from vector2.core.unit import Caller
    from vector2.data import batch
    from vector2.storage import FileRef, Storage
    from vector2.storage.paths import tenant_folder

    token = batch._request.set(batch._Request("test", Caller("tenant1"), False, set()))
    try:
        storage = Storage(backend_with(FakeS3()), settings())
        link = storage.signed_url(FileRef("farms/cow.jpg"), "5m")
    finally:
        batch._request.reset(token)
    folder = tenant_folder("tenant1")
    assert link == f"https://signed.example/vector/{folder}/farms/cow.jpg?ttl=300"


def test_settings_check_the_provider_fields() -> None:
    with pytest.raises(ValueError, match="bucket"):
        StorageSettings(provider="s3")
    with pytest.raises(ValueError, match="does not apply"):
        StorageSettings(provider="local", bucket="shop")
    with pytest.raises(ValueError, match="does not apply"):
        StorageSettings(provider="gcs", bucket="shop", region="eu-west-1")
    with pytest.raises(ValueError, match="go together"):
        settings(access_key=Secret("A" * 16))
    with pytest.raises(ValueError, match="https"):
        settings(endpoint="ftp://minio.example")
    with pytest.raises(ValueError, match="prefix"):
        settings(prefix="../escape")


def test_release_refuses_a_plain_http_endpoint(tmp_path: Path) -> None:
    plain = settings(endpoint="http://minio.internal:9000")
    with pytest.raises(StartupError, match="plain http"):
        open_storage(plain, tmp_path, flavor="release")


def test_missing_boto3_is_a_startup_error() -> None:
    if cloud.has_module("boto3"):
        pytest.skip("boto3 is installed here")
    with pytest.raises(StartupError, match=r"vector2api\[s3\]"):
        S3Backend(settings())


# Integration: only with a MinIO or S3-compatible endpoint in the environment.

ENV = ("VECTOR_TEST_S3_ENDPOINT", "VECTOR_TEST_S3_BUCKET", "VECTOR_TEST_S3_ACCESS_KEY", "VECTOR_TEST_S3_SECRET_KEY")
needs_endpoint = pytest.mark.skipif(
    not all(os.environ.get(name) for name in ENV) or not cloud.has_module("boto3"),
    reason="needs boto3 and the VECTOR_TEST_S3_* variables (a MinIO endpoint)",
)


@needs_endpoint
async def test_minio_round_trip_with_multipart() -> None:
    real = StorageSettings(
        provider="s3",
        bucket=os.environ["VECTOR_TEST_S3_BUCKET"],
        prefix=f"vector-test-{uuid.uuid4().hex[:12]}",
        endpoint=os.environ["VECTOR_TEST_S3_ENDPOINT"],
        region=os.environ.get("VECTOR_TEST_S3_REGION", "us-east-1"),
        access_key=Secret(os.environ["VECTOR_TEST_S3_ACCESS_KEY"]),
        secret_key=Secret(os.environ["VECTOR_TEST_S3_SECRET_KEY"]),
    )
    backend = S3Backend(real)
    data = b"m" * (cloud.PART + 1000)
    try:
        await put(backend, KEY, data)
        assert await backend.size(KEY) == len(data)
        assert await read_all(backend, KEY) == data
        assert await backend.files(("tenant1",), 10) == [KEY]
        await backend.delete(KEY)
        assert await backend.size(KEY) is None
    finally:
        for key in await backend.files(("tenant1",), 100):
            await backend.delete(key)


def test_release_refuses_a_plain_http_endpoint_from_the_environment(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("AWS_ENDPOINT_URL_S3", "http://minio.internal:9000")
    with pytest.raises(StartupError, match="AWS_ENDPOINT_URL_S3"):
        open_storage(settings(), tmp_path, flavor="release")
