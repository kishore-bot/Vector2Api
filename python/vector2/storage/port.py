"""The storage port: what every provider must do, and the errors they raise.

A backend receives keys that are already checked: `(tenant folder, folder..., name)`,
one text part per level. It never sees a raw client path. The checks live in
`api.Storage`, so a new provider (S3, GCS, Azure) gets them for free.
"""

from abc import ABC, abstractmethod
from collections.abc import AsyncIterator
from dataclasses import dataclass

from vector2.core.errors import VectorError

Key = tuple[str, ...]


class TooLarge(VectorError):
    """A file is bigger than `[storage] max_size`."""

    status = 413
    code = "E_TOO_LARGE"


@dataclass(frozen=True, slots=True)
class FileRef:
    """A file of the current tenant, by its path inside the tenant's folder,
    such as `farms/photos/cow.jpg`. Made by `Storage.put` or `Storage.list`."""

    path: str


class Writer(ABC):
    """One upload in progress. Its bytes stay out of sight until `commit`."""

    @abstractmethod
    async def write(self, data: bytes) -> None: ...

    @abstractmethod
    async def commit(self) -> None:
        """Makes the file visible under its name, replacing an older one."""

    @abstractmethod
    async def abort(self) -> None:
        """Throws the bytes away. Safe to call after a failed write."""


class Backend(ABC):
    """A place that keeps files. Add a provider by subclassing this and
    listing it in `api.open_storage`. Nothing else changes for the app."""

    @abstractmethod
    async def begin(self, key: Key) -> Writer:
        """Starts an upload to `key`. Creates the folders it needs."""

    @abstractmethod
    def read(self, key: Key) -> AsyncIterator[bytes]:
        """The bytes of a file in chunks. Raises `NotFound` if there is no file."""

    @abstractmethod
    async def size(self, key: Key) -> int | None:
        """The size in bytes, or None when there is no file."""

    @abstractmethod
    async def delete(self, key: Key) -> None:
        """Removes a file. Raises `NotFound` if there is no file."""

    @abstractmethod
    async def files(self, folder: Key, limit: int) -> list[Key]:
        """All files below a folder, at most `limit`. Raises `Invalid` past it."""

    def native_link(self, key: Key, ttl: int) -> str | None:
        """A link the provider signs itself, valid for `ttl` seconds, or None
        when this provider has none. Local disk has none: its links come from
        `paths.make_link`. Computing a link must not wait on the network."""
        return None
