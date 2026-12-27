"""`Storage`: the files of the current tenant. Declarations only. Every method is a
service of the storage module (`storage.put/1`, `storage.begin/1`, ...; reads are
flows: `storage.open/1`), called
with the entry first and the asker of the request second. The engine fills the
asker in from the verified caller, so a handler never passes a tenant.

    @unit
    class Photos:
        files: Storage

        @command(allow="photos:upload")
        async def upload(self, name: str, data: bytes) -> FileRef:
            return await self.files.put(f"farms/{name}", data)
"""

import asyncio
import contextlib
import inspect
from collections.abc import AsyncIterable, AsyncIterator, Iterable
from typing import Any

from vector2 import _engine, _loop
from vector2.errors import Invalid, NotFound
from vector2.storage.files import FileInfo, FileRef, seconds_of


def _piece(data: object) -> bytes:
    if not isinstance(data, (bytes, bytearray, memoryview)):
        raise Invalid("file data must be bytes")
    return bytes(data)


class Storage:
    """Files of the current tenant on the storage of one entry (`""` is `[storage]`)."""

    def __init__(self, entry: str = ""):
        self._entry = entry

    async def _ask(self, service: str, *args: object) -> Any:
        reply = _engine.module_ask(service, (self._entry, _loop.asker.get(), *args), None, self._entry)
        if inspect.isawaitable(reply):
            reply = await reply
        return reply

    async def put(self, path: str, data: bytes | Iterable[bytes] | AsyncIterable[bytes]) -> FileRef:
        """Stores `data` at `path`, replacing a file there. `data` is bytes, or pieces that
        are streamed to the storage one by one. Too big raises `TooLarge` and stores nothing.
        Local disk does not sync to the disk: after a power failure a replaced file is the
        whole old or new one, and the newest files may be missing (or, when new, empty)."""
        if isinstance(data, (bytes, bytearray, memoryview)):
            await self._ask("storage.put/1", path, bytes(data))
            return FileRef(path)
        upload = await self._ask("storage.begin/1", path)
        try:
            if isinstance(data, AsyncIterable):
                async for piece in data:
                    await self._ask("storage.write/1", upload, _piece(piece))
            else:
                for piece in data:
                    await self._ask("storage.write/1", upload, _piece(piece))
        except BaseException:
            # A cut-short upload is thrown away; a failure here is not the caller's error.
            with contextlib.suppress(Exception):
                await self._ask("storage.end/1", upload, False)
            raise
        await self._ask("storage.end/1", upload, True)
        return FileRef(path)

    async def get(self, ref: FileRef) -> bytes:
        """The whole file. Use `open` for a large one."""
        return await self._ask("storage.get/1", ref.path)

    def open(self, ref: FileRef, *, start: int = 0, end: int | None = None) -> AsyncIterator[bytes]:
        """The bytes of a file in pieces, without holding all of them at once. `start`
        and `end` read a part of it, as in a slice: `end` is not included. A `start`
        at or past the end of the file is `Invalid`."""
        for value in (start, 0 if end is None else end):
            if isinstance(value, bool) or not isinstance(value, int) or value < 0:
                raise Invalid("start and end must be whole numbers of 0 or more")
        if end is not None and end <= start:
            raise Invalid("end must be above start")
        span = () if start == 0 and end is None else (start, end)
        return self._pieces(ref.path, span)

    async def _pieces(self, path: str, span: tuple[int | None, ...]) -> AsyncIterator[bytes]:
        async for piece in self._flow("storage.open/1", _loop.asker.get(), path, *span):
            yield piece

    async def _flow(self, service: str, *args: object) -> AsyncIterator[Any]:
        """The items of a flow of the storage module. Leaving early closes it, so the
        module stops reading."""
        flow = _engine.module_flow(service, (self._entry, *args), self._entry)
        try:
            async for item in flow:
                yield item
        finally:
            flow.close()

    async def exists(self, ref: FileRef) -> bool:
        """Whether the file is there."""
        return (await self._ask("storage.size/1", ref.path)) is not None

    async def size(self, ref: FileRef) -> int:
        """The size in bytes. Raises `NotFound` if the file is missing."""
        size = await self._ask("storage.size/1", ref.path)
        if size is None:
            raise NotFound("there is no such file")
        return size

    async def delete(self, ref: FileRef) -> None:
        """Removes the file. Raises `NotFound` if it is missing."""
        await self._ask("storage.delete/1", ref.path)

    async def info(self, ref: FileRef) -> FileInfo:
        """The size, the content type (by the end of the name) and the provider's etag of
        the file, without reading it. Raises `NotFound` if the file is missing. Choose
        `start` and `end` of `open` from the size."""
        found = await self._ask("storage.stat/1", ref.path)
        if found is None:
            raise NotFound("there is no such file")
        return FileInfo(*found)

    async def list_files(self, folder: str = "") -> list[FileRef]:
        """Every file below `folder` of the tenant ("" for all)."""
        return [FileRef(path) async for path in self._flow("storage.list/1", _loop.asker.get(), folder)]

    async def signed_url(self, ref: FileRef, expires: str | int = "10m") -> str:
        """A link to the file that stops working after `expires`, such as "10m"."""
        return await self._ask("storage.link/1", ref.path, seconds_of(expires), False)

    async def share_link(self, ref: FileRef, expires: str | int = "10m") -> str:
        """A read-only link for the caller's own file. The caller needs `files:share`."""
        return await self._ask("storage.link/1", ref.path, seconds_of(expires), True)

    def open_link(self, link: str) -> AsyncIterator[bytes]:
        """The bytes behind a link from `signed_url` or `share_link`. Needs no tenant:
        the link is the permission, and a forged or expired one raises `Forbidden`."""
        return self._link_pieces(link)

    async def _link_pieces(self, link: str) -> AsyncIterator[bytes]:
        # No asker: the signature of the link is the permission.
        async for piece in self._flow("storage.read_link/1", link):
            yield piece
