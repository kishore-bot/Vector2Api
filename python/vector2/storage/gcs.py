"""Google Cloud Storage. Uses google-cloud-storage (extra `gcs`). Every SDK call
runs on the blocking pool, never on the event loop.

An upload is spooled to a temporary file while it arrives (in memory up to one
part, then on disk), and sent at `commit` with the library's resumable upload.
`abort` drops the spool, so nothing reaches the bucket.
"""

import datetime
import json
import tempfile
import threading
from collections.abc import AsyncIterator
from typing import Any

from vector2.core.errors import NotFound, StartupError
from vector2.runtime import pools
from vector2.storage import cloud
from vector2.storage.port import Backend, Key, Writer
from vector2.storage.settings import StorageSettings


class GCSBackend(Backend):
    """Objects in one bucket. `bucket` is a google `Bucket`; by default it is
    made from the settings. A test passes its own bucket."""

    def __init__(self, settings: StorageSettings, bucket: Any = None):
        # The SDK must be installed now, so a missing extra fails at startup.
        cloud.sdk("google.cloud.storage", "gcs")
        self._prefix = settings.prefix
        self._settings = settings
        self._made = bucket
        self._lock = threading.Lock()

    def _bucket(self) -> Any:
        """The bucket, made on first use. Building the client looks up credentials,
        which must not happen while the app is wired (a sealed config has placeholders)."""
        with self._lock:
            if self._made is None:
                self._made = self._make(self._settings)
            return self._made

    @staticmethod
    def _make(settings: StorageSettings) -> Any:
        storage = cloud.sdk("google.cloud.storage", "gcs")
        credentials = None
        if settings.credential is not None:
            # A service account key given as text in the vault. google-auth comes with google-cloud-storage.
            from google.oauth2 import service_account

            try:
                info = json.loads(settings.credential.reveal())
            except ValueError as error:
                raise StartupError("storage.credential must be the text of a service account JSON key") from error
            credentials = service_account.Credentials.from_service_account_info(info)
        options = {"api_endpoint": settings.endpoint} if settings.endpoint else None
        client = storage.Client(project=settings.project, credentials=credentials, client_options=options)
        return client.bucket(settings.bucket)

    def _name(self, key: Key) -> str:
        return cloud.key_name(self._prefix, key)

    async def begin(self, key: Key) -> Writer:
        return _GCSWriter(self._bucket(), self._name(key))

    async def read(self, key: Key) -> AsyncIterator[bytes]:
        reader = await pools.blocking.run(self._open, self._name(key))
        try:
            while True:
                chunk = await pools.blocking.run(reader.read, cloud.CHUNK)
                if not chunk:
                    return
                yield chunk
        finally:
            reader.close()

    def _open(self, name: str) -> Any:
        blob = self._bucket().get_blob(name)
        if blob is None:
            raise NotFound("there is no such file")
        return blob.open("rb")

    async def size(self, key: Key) -> int | None:
        return await pools.blocking.run(self._size, self._name(key))

    def _size(self, name: str) -> int | None:
        blob = self._bucket().get_blob(name)
        return None if blob is None else int(blob.size or 0)

    async def delete(self, key: Key) -> None:
        await pools.blocking.run(self._delete, self._name(key))

    def _delete(self, name: str) -> None:
        blob = self._bucket().get_blob(name)
        if blob is None:
            raise NotFound("there is no such file")
        blob.delete()

    async def files(self, folder: Key, limit: int) -> list[Key]:
        return await pools.blocking.run(self._files, folder, limit)

    def _files(self, folder: Key, limit: int) -> list[Key]:
        base = self._name(folder) + "/"
        blobs = self._bucket().list_blobs(prefix=base)
        return cloud.collect((blob.name for blob in blobs), base, folder, limit)

    def native_link(self, key: Key, ttl: int) -> str | None:
        blob = self._bucket().blob(self._name(key))
        try:
            return blob.generate_signed_url(
                version="v4", expiration=datetime.timedelta(seconds=ttl), method="GET"
            )
        except Exception:
            # Signing needs a key that can sign (a service account, or an IAM signing
            # permission). Without one, the app's own signed link is used instead.
            return None


class _GCSWriter(Writer):
    """The spool of one upload. Its bytes go to the bucket only at `commit`."""

    def __init__(self, bucket: Any, name: str):
        self._bucket = bucket
        self._name = name
        # Memory up to one part, then a temporary file, so memory stays bounded.
        self._spool = tempfile.SpooledTemporaryFile(max_size=cloud.PART)

    async def write(self, data: bytes) -> None:
        await pools.blocking.run(self._spool.write, data)

    async def commit(self) -> None:
        await pools.blocking.run(self._upload)

    async def abort(self) -> None:
        self._spool.close()

    def _upload(self) -> None:
        try:
            self._spool.seek(0)
            # The library sends a large file in resumable chunks by itself.
            self._bucket.blob(self._name).upload_from_file(self._spool, rewind=True)
        finally:
            self._spool.close()
