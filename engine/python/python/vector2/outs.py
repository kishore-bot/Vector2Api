"""Answers that are not JSON, said by the return type. Only values: the engine
checks and writes them in Rust.

    @query(path="/{id}/invoice", allow="invoices:read")
    async def invoice(self, id: int) -> File:
        return File.at("invoices", f"{id}.pdf")
"""

from dataclasses import dataclass
from typing import TYPE_CHECKING

from vector2.answer import Header

if TYPE_CHECKING:
    from vector2.storage import FileRef, Storage

__all__ = ["Download", "File", "Html", "Media", "Redirect", "Reply", "SetCookie", "Text"]


@dataclass(frozen=True, slots=True)
class Html:
    """`text/html`. The app writes the HTML: escape every value of a user with
    `html.escape`, or the page runs their script."""

    body: str


@dataclass(frozen=True, slots=True)
class Text:
    """`text/plain`."""

    body: str


@dataclass(frozen=True, slots=True)
class Media:
    """The media type of an answer of bytes: `-> Annotated[bytes, Media("image/png")]`."""

    type: str


@dataclass(frozen=True, slots=True)
class Redirect:
    """Sends the client on. `to` is a path of the app, such as "/tasks/7", or an
    address whose origin `[answers] redirects` names."""

    to: str
    status: int = 303


@dataclass(frozen=True, slots=True)
class File:
    """A file to save or show. `File.at` reads it below a folder of `[answers]`,
    `File.of` sends bytes."""

    folder: str | None
    path: str | None
    data: bytes | None
    name: str | None
    inline: bool

    @classmethod
    def at(cls, folder: str, path: str, *, name: str | None = None, inline: bool = False) -> "File":
        """`path` below the folder named `folder`. `name` is what the client saves it
        as. `inline` shows it in the browser, only for types that cannot run code."""
        return cls(folder, path, None, name, inline)

    @classmethod
    def of(cls, data: bytes, name: str, *, inline: bool = False) -> "File":
        """These bytes, saved as `name`."""
        return cls(None, None, data, name, inline)


@dataclass(frozen=True, slots=True)
class Download:
    """A file of `Storage` as the answer. The engine asks the storage module for
    it, with the rights of the caller as `storage.get` does, and sends it in pieces
    while the client takes them: no byte passes through Python.

    `storage`: the `Storage` it is in, when it is not the one of `[storage]`."""

    ref: "FileRef"
    name: str | None = None
    inline: bool = False
    storage: "Storage | None" = None


@dataclass(frozen=True, slots=True)
class SetCookie:
    """A cookie of a `Reply`. Secure, HttpOnly and SameSite=Lax unless said otherwise."""

    name: str
    value: str
    max_age: int | None = None
    path: str = "/"
    domain: str | None = None
    secure: bool = True
    http_only: bool = True
    same_site: str = "lax"


@dataclass(frozen=True, slots=True)
class Reply[T]:
    """The answer with things made at run time. The method says `-> Reply[TaskOut]`:
    `value` goes out as `TaskOut`, with these headers and cookies. `status` is 201
    or 202 when it is not that of `success=`.

    A `@raw` route says `-> Reply[bytes]`: `value` is the body, `status` any of
    200-299 and 400-599, and `media` its type."""

    value: T
    headers: tuple[Header, ...] | list[Header] = ()
    cookies: tuple[SetCookie, ...] | list[SetCookie] = ()
    status: int | None = None
    media: str | None = None
