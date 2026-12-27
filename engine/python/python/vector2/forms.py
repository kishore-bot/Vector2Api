"""Forms and files that come in. The engine reads them in Rust while they come.

    @dataclass
    class NewPhoto:
        title: Annotated[str, MaxLen(100)]
        photo: Annotated[Upload, MaxSize("5 MB"), Types("image/png", "image/jpeg")]

    @command(path="/", allow="photos:add")
    async def add(self, new: Annotated[NewPhoto, Form()]) -> PhotoOut:
        await new.photo.save(self.files, "photos/1.png")
"""

from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import BinaryIO

__all__ = ["Form", "MaxSize", "Types", "Upload"]

_PIECE = 64 * 1024


@dataclass(frozen=True, slots=True)
class Form:
    """The body is a form: `application/x-www-form-urlencoded` or `multipart/form-data`."""


@dataclass(frozen=True, slots=True)
class MaxSize:
    """The most bytes of one file: "500 KB", "5 MB" or "1 GB" (1 KB is 1024 bytes)."""

    size: str


class Types:
    """The kinds of file that are taken, told by the first bytes of the file and not
    by what the client says."""

    __slots__ = ("names",)

    def __init__(self, *names: str):
        self.names = names


class Upload:
    """A file of a form. `filename` is what the client called it: data, never a path.
    `content_type` is what the first bytes say (None when they say nothing);
    `claimed_type` is what the client said, which nobody checked."""

    __slots__ = ("filename", "claimed_type", "content_type", "size", "_file")

    def __init__(self, filename: str, claimed_type: str, content_type: str | None, size: int, file: BinaryIO):
        self.filename = filename
        self.claimed_type = claimed_type
        self.content_type = content_type
        self.size = size
        self._file = file

    def open(self) -> BinaryIO:
        """The file from its start, to read. It is gone when the Upload is."""
        self._file.seek(0)
        return self._file

    async def read(self) -> bytes:
        """The whole file. For a large one use `open` or `save`."""
        return self.open().read()

    async def pieces(self) -> AsyncIterator[bytes]:
        file = self.open()
        while piece := file.read(_PIECE):
            yield piece

    async def save(self, storage, path: str):
        """Stores the file at `path` of a `Storage`, in pieces. Gives its `FileRef`."""
        return await storage.put(path, self.pieces())

    def __del__(self):
        file = getattr(self, "_file", None)
        if file is not None:
            file.close()
