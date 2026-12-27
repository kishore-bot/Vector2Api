"""`Upload`, a file of a form. Glue only: what needs `await`."""

import asyncio
import io
from collections.abc import AsyncIterator
from typing import BinaryIO

from vector2 import _engine, _loop

_PIECE = 64 * 1024


class Upload:
    """A file of a form. `filename` is what the client called it: data, never a path.
    `content_type` is what the first bytes say (None when they say nothing);
    `claimed_type` is what the client said, which nobody checked."""

    __slots__ = ("filename", "claimed_type", "content_type", "size", "_file", "_body")

    def __init__(self, filename: str, claimed_type: str, content_type: str | None, size: int, file: BinaryIO, body):
        self.filename = filename
        self.claimed_type = claimed_type
        self.content_type = content_type
        self.size = size
        self._file = file
        # The same bytes, held by the engine for `save`.
        self._body = body

    def open(self) -> BinaryIO:
        """The file from its start, to read. It is gone when the Upload is."""
        self._file.seek(0)
        return self._file

    async def read(self) -> bytes:
        """The whole file. For a large one use `pieces` or `save`."""
        file = self.open()
        # A large file is on disk, which is not read on the event loop.
        return file.read() if isinstance(file, io.BytesIO) else await asyncio.to_thread(file.read)

    async def pieces(self) -> AsyncIterator[bytes]:
        file = self.open()
        on_disk = not isinstance(file, io.BytesIO)
        while piece := (await asyncio.to_thread(file.read, _PIECE) if on_disk else file.read(_PIECE)):
            yield piece

    async def save(self, storage, path: str):
        """Stores the file at `path` of a `Storage`, and gives its `FileRef`. The
        engine sends it to the storage itself: no byte of it passes through Python."""
        from vector2.storage.files import FileRef

        await _engine.upload_save(self._body, storage._entry, _loop.asker.get(), path)
        return FileRef(path)

    def __del__(self):
        file = getattr(self, "_file", None)
        if file is not None:
            file.close()
