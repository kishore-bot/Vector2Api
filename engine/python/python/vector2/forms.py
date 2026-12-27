"""Forms and files that come in. The engine reads them in Rust while they come.

    @dataclass
    class NewPhoto:
        title: Annotated[str, MaxLen(100)]
        photo: Annotated[Upload, MaxSize("5 MB"), Types("image/png", "image/jpeg")]

    @command(path="/", allow="photos:add")
    async def add(self, new: Annotated[NewPhoto, Form()]) -> PhotoOut:
        await new.photo.save(self.files, "photos/1.png")
"""

from dataclasses import dataclass

from vector2._upload import Upload

__all__ = ["Form", "MaxSize", "Types", "Upload"]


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
