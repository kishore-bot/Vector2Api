"""S3, and S3-compatible stores such as MinIO and Cloudflare R2. Uses boto3
(extra `s3`). Every SDK call runs on the blocking pool, never on the event loop.

A small file is one `put_object`. A file of one part or more is a multipart
upload: its parts are invisible until `commit` completes it, and `abort`
cancels it, so a failed upload leaves nothing behind.
"""

from collections.abc import AsyncIterator
from contextlib import suppress
from typing import Any

from vector2.core.errors import NotFound
from vector2.runtime import pools
from vector2.storage import cloud
from vector2.storage.port import Backend, Key, Writer
from vector2.storage.settings import StorageSettings


class S3Backend(Backend):
    """Objects in one bucket. `client` is a boto3 S3 client; by default it is made
    from the settings. A test passes its own client."""

    def __init__(self, settings: StorageSettings, client: Any = None):
        self._bucket = settings.bucket
        self._prefix = settings.prefix
        self._client = client if client is not None else self._make(settings)

    @staticmethod
    def _make(settings: StorageSettings) -> Any:
        boto3 = cloud.sdk("boto3", "s3")
        # None means "not set": boto3 then uses its standard chain for keys and region.
        return boto3.client(
            "s3",
            endpoint_url=settings.endpoint,
            region_name=settings.region,
            aws_access_key_id=settings.access_key.reveal() if settings.access_key else None,
            aws_secret_access_key=settings.secret_key.reveal() if settings.secret_key else None,
        )

    def _name(self, key: Key) -> str:
        return cloud.key_name(self._prefix, key)

    async def begin(self, key: Key) -> Writer:
        # Nothing is sent yet: a small file never becomes a multipart upload.
        return _S3Writer(self._client, self._bucket, self._name(key))

    async def read(self, key: Key) -> AsyncIterator[bytes]:
        body = await pools.blocking.run(self._get, self._name(key))
        try:
            while True:
                chunk = await pools.blocking.run(body.read, cloud.CHUNK)
                if not chunk:
                    return
                yield chunk
        finally:
            body.close()

    def _get(self, name: str) -> Any:
        try:
            return self._client.get_object(Bucket=self._bucket, Key=name)["Body"]
        except Exception as error:
            if cloud.is_missing(error):
                raise NotFound("there is no such file") from error
            raise

    async def size(self, key: Key) -> int | None:
        return await pools.blocking.run(self._size, self._name(key))

    def _size(self, name: str) -> int | None:
        try:
            return int(self._client.head_object(Bucket=self._bucket, Key=name)["ContentLength"])
        except Exception as error:
            if cloud.is_missing(error):
                return None
            raise

    async def delete(self, key: Key) -> None:
        await pools.blocking.run(self._delete, self._name(key))

    def _delete(self, name: str) -> None:
        if self._size(name) is None:
            raise NotFound("there is no such file")
        self._client.delete_object(Bucket=self._bucket, Key=name)

    async def files(self, folder: Key, limit: int) -> list[Key]:
        return await pools.blocking.run(self._files, folder, limit)

    def _files(self, folder: Key, limit: int) -> list[Key]:
        base = self._name(folder) + "/"
        pages = self._client.get_paginator("list_objects_v2").paginate(Bucket=self._bucket, Prefix=base)
        names = (item["Key"] for page in pages for item in page.get("Contents", []))
        return cloud.collect(names, base, folder, limit)

    def native_link(self, key: Key, ttl: int) -> str | None:
        # Signed with the keys of this client. The link works until `ttl` seconds pass.
        return self._client.generate_presigned_url(
            "get_object", Params={"Bucket": self._bucket, "Key": self._name(key)}, ExpiresIn=ttl
        )


class _S3Writer(Writer):
    """Bytes wait in memory until a part is full. Then one part is sent. At
    `commit`, a file with no full part is a single put; otherwise the last part
    is sent and the upload is completed."""

    def __init__(self, client: Any, bucket: str, name: str):
        self._client = client
        self._bucket = bucket
        self._name = name
        self._buffer = bytearray()
        self._upload_id: str | None = None
        self._parts: list[dict[str, Any]] = []

    async def write(self, data: bytes) -> None:
        self._buffer += data
        while len(self._buffer) >= cloud.PART:
            part = bytes(self._buffer[: cloud.PART])
            del self._buffer[: cloud.PART]
            await pools.blocking.run(self._send_part, part)

    async def commit(self) -> None:
        await pools.blocking.run(self._finish)

    async def abort(self) -> None:
        await pools.blocking.run(self._cancel)

    def _send_part(self, part: bytes) -> None:
        if self._upload_id is None:
            created = self._client.create_multipart_upload(Bucket=self._bucket, Key=self._name)
            self._upload_id = created["UploadId"]
        number = len(self._parts) + 1
        reply = self._client.upload_part(
            Bucket=self._bucket, Key=self._name, UploadId=self._upload_id, PartNumber=number, Body=part
        )
        self._parts.append({"ETag": reply["ETag"], "PartNumber": number})

    def _finish(self) -> None:
        if self._upload_id is None:
            self._client.put_object(Bucket=self._bucket, Key=self._name, Body=bytes(self._buffer))
            self._buffer.clear()
            return
        if self._buffer:
            self._send_part(bytes(self._buffer))
            self._buffer.clear()
        self._client.complete_multipart_upload(
            Bucket=self._bucket,
            Key=self._name,
            UploadId=self._upload_id,
            MultipartUpload={"Parts": self._parts},
        )

    def _cancel(self) -> None:
        self._buffer.clear()
        if self._upload_id is not None:
            # Best effort: an upload nobody completes is removed by a bucket lifecycle rule.
            with suppress(Exception):
                self._client.abort_multipart_upload(Bucket=self._bucket, Key=self._name, UploadId=self._upload_id)
            self._upload_id = None
