"""`Storage`: the files a unit uses. The same code runs on every provider; only
`[storage] provider` in vector.toml changes.

    @unit
    class Photos:
        files: Storage

        @command(allow="photos:upload")
        async def upload(self, name: str, data: bytes) -> FileRef:
            return await self.files.put(f"farms/{name}", data)

Every file belongs to the tenant of the request. A tenant gets its own folder
and no path can leave it, so one tenant never reads another tenant's files.
"""

import os
import time
from collections.abc import AsyncIterable, AsyncIterator, Callable, Iterable
from pathlib import Path
from typing import Any

from vector2.config.levels import refused
from vector2.core.errors import Forbidden, Invalid, NotFound, StartupError
from vector2.data import batch
from vector2.runtime.scope import seconds
from vector2.storage import paths, share
from vector2.storage.port import Backend, FileRef, Key, TooLarge

# Each backend loads when open_storage picks it (PEP 810), so an app pays only for its own.
lazy from vector2.storage.azure import AzureBackend
lazy from vector2.storage.gcs import GCSBackend
lazy from vector2.storage.local import LocalBackend
lazy from vector2.storage.s3 import S3Backend
from vector2.storage.settings import StorageSettings

# How many files one `list_files` call returns at most.
LIST_LIMIT = 10_000


class Storage:
    """Files of the current tenant. Inject it with `files: Storage`."""

    def __init__(
        self, backend: Backend, settings: StorageSettings, *, clock: Callable[[], float] = time.time
    ):
        self._backend = backend
        self._settings = settings
        self._clock = clock

    @property
    def link_prefix(self) -> str:
        """The address of signed links. A share link is this plus `/share`."""
        return self._settings.link_prefix

    def _key(self, path: str) -> Key:
        """The internal key of a client path in the tenant's folder."""
        return (self._folder(), *paths.clean_path(path).split("/"))

    def _folder(self) -> str:
        """The tenant folder of the request. Files need a tenant, so there is
        no shared area that every tenant could reach."""
        req = batch.request()
        if req is None or req.public or req.caller is None:
            raise Forbidden("files need the tenant of a request. Use them in a route that has one")
        return paths.tenant_folder(req.caller.tenant)

    async def put(self, path: str, data: Any) -> FileRef:
        """Stores `data` at `path`, such as `farms/cow.jpg`, replacing a file
        there. `data` is bytes, or an iterable or async iterable of bytes that
        is streamed. Bigger than `max_size` raises `TooLarge` and stores nothing."""
        key = self._key(path)
        writer = await self._backend.begin(key)
        size = 0
        try:
            async for chunk in _chunks(data):
                size += len(chunk)
                if size > self._settings.max_size:
                    raise TooLarge(f"the file is bigger than {self._settings.max_size} bytes")
                await writer.write(chunk)
            await writer.commit()
        except BaseException:
            await writer.abort()
            raise
        return FileRef(_path_of(key))

    async def get(self, ref: FileRef) -> bytes:
        """The whole file. Use `open` for a large one."""
        key = self._key(ref.path)
        size = await self._existing_size(key)
        if size > self._settings.max_size:
            raise TooLarge(f"the file is bigger than {self._settings.max_size} bytes. Use open()")
        return b"".join([chunk async for chunk in self._backend.read(key)])

    def open(self, ref: FileRef) -> AsyncIterator[bytes]:
        """The bytes of a file in chunks, without holding all of them at once.
        A missing file raises `NotFound` when the first chunk is read."""
        return self._backend.read(self._key(ref.path))

    async def exists(self, ref: FileRef) -> bool:
        """Whether the file is there."""
        return (await self._backend.size(self._key(ref.path))) is not None

    async def size(self, ref: FileRef) -> int:
        """The size of the file in bytes. Raises `NotFound` if it is missing."""
        return await self._existing_size(self._key(ref.path))

    async def delete(self, ref: FileRef) -> None:
        """Removes the file. Raises `NotFound` if it is missing."""
        await self._backend.delete(self._key(ref.path))

    async def list_files(self, folder: str = "") -> list[FileRef]:
        """Every file below `folder` of the tenant ("" for all). Hidden upload
        files are not listed. More than `LIST_LIMIT` files raises `Invalid`."""
        if folder:
            base: Key = (self._folder(), *paths.clean_path(folder).split("/"))
        else:
            base = (self._folder(),)
        return [FileRef(_path_of(key)) for key in await self._backend.files(base, LIST_LIMIT)]

    def signed_url(self, ref: FileRef, expires: str | float = "10m") -> str:
        """A link to the file that stops working after `expires`, such as
        "10m". Local disk signs it with `storage.signing_key`, and `open_link`
        checks it in constant time. S3, GCS and Azure sign it with their own keys
        when they can. The link names one object under the tenant folder, so it
        cannot reach another tenant."""
        folder, path = self._folder(), paths.clean_path(ref.path)
        try:
            ttl = seconds(expires)
        except ValueError as e:
            raise Invalid(str(e)) from None
        if not 0 < ttl <= self._settings.max_link_seconds:
            raise Invalid(f"expires must be above 0 and at most {self._settings.max_link_seconds} seconds")
        # A cloud provider signs its own link when it can. It names only this one
        # object, which sits under the tenant folder, so it cannot reach another tenant.
        native = self._backend.native_link((folder, *path.split("/")), int(ttl))
        if native is not None:
            return native
        expiry = int(self._clock() + ttl)
        return paths.make_link(self._signing_key(), self._settings.link_prefix, folder, path, expiry)

    def open_link(self, link: str) -> AsyncIterator[bytes]:
        """The bytes behind a link from `signed_url`. Forged, changed or expired
        links raise `Forbidden`. This needs no request, so a route can serve it."""
        folder, path = paths.read_link(self._signing_key(), self._settings.link_prefix, link, self._clock())
        return self._backend.read((folder, *path.split("/")))

    def share_link(self, ref: FileRef, caller: Any, expires: str | float = "10m") -> str:
        """A read-only link to a file for `caller`, which needs `files:share`.
        It works without a request: the tenant comes from `caller`. Forged,
        changed or expired links raise `Forbidden` in `open_share`."""
        if "files:share" not in caller.permissions:
            raise Forbidden("creating a share link needs the files:share permission")
        try:
            ttl = seconds(expires)
        except ValueError as e:
            raise Invalid(str(e)) from None
        if not 0 < ttl <= self._settings.max_link_seconds:
            raise Invalid(f"expires must be above 0 and at most {self._settings.max_link_seconds} seconds")
        folder, path = paths.tenant_folder(caller.tenant), paths.clean_path(ref.path)
        expiry = int(self._clock() + ttl)
        return share.make_share(self._signing_key(), self._settings.link_prefix + "/share", folder, path, expiry)

    def open_share(self, link: str) -> AsyncIterator[bytes]:
        """The bytes behind a link from `share_link`. Needs no request."""
        folder, path = share.read_share(self._signing_key(), self._settings.link_prefix + "/share", link, self._clock())
        return self._backend.read((folder, *path.split("/")))

    def _signing_key(self) -> bytes:
        if self._settings.signing_key is None:
            raise StartupError(
                "storage.signing_key is not set, so links cannot be signed. "
                "Store it with: vector secrets set storage.signing_key"
            )
        return self._settings.signing_key.reveal().encode()

    async def _existing_size(self, key: Key) -> int:
        size = await self._backend.size(key)
        if size is None:
            raise NotFound("there is no such file")
        return size


def open_storage(settings: StorageSettings, folder: Path, *, flavor: str = "release") -> Storage:
    """The storage of `[storage]`. Local files live in `folder / settings.path`.
    A cloud endpoint over plain http is refused in every flavor but dev. The
    flavor is strict by default, so a caller that forgets it gets the safe rule."""
    if settings.provider == "local":
        return Storage(LocalBackend(folder / settings.path), settings)
    plain = settings.endpoint is not None and settings.endpoint.startswith("http://")
    if plain and refused("storage.plain_http", flavor):
        raise StartupError(
            f"[storage] endpoint {settings.endpoint} is plain http, which the {flavor} flavor refuses. "
            "Use an https address"
        )
    if refused("storage.plain_http", flavor):
        _refuse_env_endpoint(settings.provider, flavor)
    if settings.provider == "s3":
        return Storage(S3Backend(settings), settings)
    if settings.provider == "gcs":
        return Storage(GCSBackend(settings), settings)
    return Storage(AzureBackend(settings), settings)


def _refuse_env_endpoint(provider: str, flavor: str) -> None:
    """The SDKs read an endpoint from the environment when [storage] has none.
    Outside dev, a plain-http one or a GCS emulator host is refused."""
    if provider == "s3":
        for name in ("AWS_ENDPOINT_URL", "AWS_ENDPOINT_URL_S3"):
            if os.environ.get(name, "").startswith("http://"):
                raise StartupError(f"{name} is plain http, which the {flavor} flavor refuses. Use an https address")
    if provider == "gcs" and os.environ.get("STORAGE_EMULATOR_HOST"):
        raise StartupError(f"STORAGE_EMULATOR_HOST is set, which the {flavor} flavor refuses")


def _path_of(key: Key) -> str:
    return "/".join(key[1:])


async def _chunks(data: Any) -> AsyncIterator[bytes]:
    if isinstance(data, bytes | bytearray | memoryview):
        items: Iterable[Any] | AsyncIterable[Any] = [data]
    else:
        items = data
    if isinstance(items, AsyncIterable):
        async for chunk in items:
            yield _checked(chunk)
    else:
        for chunk in items:
            yield _checked(chunk)


def _checked(chunk: Any) -> bytes:
    if not isinstance(chunk, bytes | bytearray | memoryview):
        raise Invalid("file data must be bytes")
    return bytes(chunk)
