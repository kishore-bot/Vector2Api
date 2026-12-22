"""Azure Blob Storage. Uses azure-storage-blob, and azure-identity when no
credential is given (extra `azure`). Every SDK call runs on the blocking pool.

A file of one block or more is staged block by block and committed as one
list, so it is invisible until `commit`. `abort` just drops the bytes: staged
blocks that are never committed are removed by Azure itself.
"""

import base64
import datetime
from collections.abc import AsyncIterator
from typing import Any

from vector2.core.errors import NotFound
from vector2.runtime import pools
from vector2.storage import cloud
from vector2.storage.port import Backend, Key, Writer
from vector2.storage.settings import StorageSettings


class AzureBackend(Backend):
    """Blobs in one container. `container` is an azure `ContainerClient`; by
    default it is made from the settings. A test passes its own container."""

    def __init__(self, settings: StorageSettings, container: Any = None):
        self._prefix = settings.prefix
        self._account_key: str | None = None
        if settings.credential is not None and "sig=" not in settings.credential.reveal():
            # An account key (a SAS token has "sig=" and cannot sign links here).
            self._account_key = settings.credential.reveal()
        self._container = container if container is not None else self._make(settings)

    @staticmethod
    def _make(settings: StorageSettings) -> Any:
        blob = cloud.sdk("azure.storage.blob", "azure")
        if settings.credential is not None:
            # The SDK takes an account key or a SAS token as a plain string.
            credential: Any = settings.credential.reveal()
        else:
            credential = cloud.sdk("azure.identity", "azure").DefaultAzureCredential()
        service = blob.BlobServiceClient(account_url=settings.endpoint, credential=credential)
        return service.get_container_client(settings.bucket)

    def _name(self, key: Key) -> str:
        return cloud.key_name(self._prefix, key)

    async def begin(self, key: Key) -> Writer:
        return _AzureWriter(self._container.get_blob_client(self._name(key)))

    async def read(self, key: Key) -> AsyncIterator[bytes]:
        chunks = await pools.blocking.run(self._download, self._name(key))
        while True:
            chunk = await pools.blocking.run(next, chunks, b"")
            if not chunk:
                return
            yield chunk

    def _download(self, name: str) -> Any:
        try:
            return self._container.get_blob_client(name).download_blob().chunks()
        except Exception as error:
            if cloud.is_missing(error):
                raise NotFound("there is no such file") from error
            raise

    async def size(self, key: Key) -> int | None:
        return await pools.blocking.run(self._size, self._name(key))

    def _size(self, name: str) -> int | None:
        try:
            return int(self._container.get_blob_client(name).get_blob_properties().size)
        except Exception as error:
            if cloud.is_missing(error):
                return None
            raise

    async def delete(self, key: Key) -> None:
        await pools.blocking.run(self._delete, self._name(key))

    def _delete(self, name: str) -> None:
        try:
            self._container.get_blob_client(name).delete_blob()
        except Exception as error:
            if cloud.is_missing(error):
                raise NotFound("there is no such file") from error
            raise

    async def files(self, folder: Key, limit: int) -> list[Key]:
        return await pools.blocking.run(self._files, folder, limit)

    def _files(self, folder: Key, limit: int) -> list[Key]:
        base = self._name(folder) + "/"
        blobs = self._container.list_blobs(name_starts_with=base)
        return cloud.collect((blob.name for blob in blobs), base, folder, limit)

    def native_link(self, key: Key, ttl: int) -> str | None:
        if self._account_key is None:
            return None  # a SAS token or the platform's identity cannot sign here
        blob = cloud.sdk("azure.storage.blob", "azure")
        name = self._name(key)
        sas = blob.generate_blob_sas(
            account_name=self._container.account_name,
            container_name=self._container.container_name,
            blob_name=name,
            account_key=self._account_key,
            permission=blob.BlobSasPermissions(read=True),
            expiry=datetime.datetime.now(datetime.UTC) + datetime.timedelta(seconds=ttl),
        )
        return f"{self._container.get_blob_client(name).url}?{sas}"


class _AzureWriter(Writer):
    """Bytes wait in memory until a block is full. Then the block is staged.
    At `commit` the staged blocks become the blob, in order."""

    def __init__(self, blob: Any):
        self._blob = blob
        self._buffer = bytearray()
        self._blocks: list[str] = []

    async def write(self, data: bytes) -> None:
        self._buffer += data
        while len(self._buffer) >= cloud.PART:
            part = bytes(self._buffer[: cloud.PART])
            del self._buffer[: cloud.PART]
            await pools.blocking.run(self._stage, part)

    async def commit(self) -> None:
        await pools.blocking.run(self._finish)

    async def abort(self) -> None:
        self._buffer.clear()

    def _stage(self, part: bytes) -> None:
        # Block ids must all have the same length, so they are numbers padded to eight digits.
        block_id = base64.b64encode(f"{len(self._blocks):08d}".encode()).decode()
        self._blob.stage_block(block_id=block_id, data=part)
        self._blocks.append(block_id)

    def _finish(self) -> None:
        if not self._blocks and not self._buffer:
            self._blob.upload_blob(b"", overwrite=True)
            return
        if self._buffer:
            self._stage(bytes(self._buffer))
            self._buffer.clear()
        self._blob.commit_block_list(self._blocks)
