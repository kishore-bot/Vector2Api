"""An in-memory storage backend for the file tests. Helper only, not a test.
It serves reads in 5-byte chunks, so range slicing is tested across chunks."""

from collections.abc import AsyncIterator

from vector2.core.errors import Invalid, NotFound
from vector2.storage.port import Backend, Key, Writer

READ_CHUNK = 5


class _Buffer(Writer):
    def __init__(self, backend: "MemoryBackend", key: Key):
        self._backend = backend
        self._key = key
        self._data = bytearray()

    async def write(self, data: bytes) -> None:
        self._data += data

    async def commit(self) -> None:
        self._backend.store[self._key] = bytes(self._data)

    async def abort(self) -> None:
        self._data = bytearray()


class MemoryBackend(Backend):
    def __init__(self) -> None:
        self.store: dict[Key, bytes] = {}

    async def begin(self, key: Key) -> Writer:
        return _Buffer(self, key)

    def read(self, key: Key) -> AsyncIterator[bytes]:
        async def chunks():
            if key not in self.store:
                raise NotFound("there is no such file")
            data = self.store[key]
            for start in range(0, len(data), READ_CHUNK):
                yield data[start:start + READ_CHUNK]

        return chunks()

    async def size(self, key: Key) -> int | None:
        return len(self.store[key]) if key in self.store else None

    async def delete(self, key: Key) -> None:
        if key not in self.store:
            raise NotFound("there is no such file")
        del self.store[key]

    async def files(self, folder: Key, limit: int) -> list[Key]:
        found = sorted(key for key in self.store if key[:len(folder)] == folder)
        if len(found) > limit:
            raise Invalid("too many files")
        return found
