"""Large files that arrive in parts (tus 1.0). Declarations only: the work is done
in Rust, by the module `uploads`.

    @unit
    class Videos:
        uploads: Uploads

        @command(allow="uploads:write")
        async def publish(self, upload_id: str) -> str:
            done = await self.uploads.finished(upload_id)
            return done.ref.path

A client uploads to `/uploads` with any tus 1.0 library and gives your handler the
`id` of the URL it got. The settings are `[uploads]` of vector.toml.
"""

import inspect
from dataclasses import dataclass

from vector2 import _engine, _loop
from vector2.storage.files import FileRef

__all__ = ["FinishedUpload", "Uploads"]


@dataclass(frozen=True, slots=True)
class FinishedUpload:
    """A complete upload as one file of the tenant. `name` and `type` are what the
    client said: check them before you trust them."""

    ref: FileRef
    name: str
    type: str
    size: int


class Uploads:
    """The finished uploads of the signed-in user."""

    async def finished(self, upload_id: str) -> FinishedUpload:
        """The file of a complete upload. It now belongs to the app: keep it or
        delete it. Raises `NotFound` for an upload that is not the caller's, and
        `Conflict` while bytes are missing."""
        reply = _engine.module_ask("uploads.finished/1", (_loop.asker.get(), upload_id), None, "")
        if inspect.isawaitable(reply):
            reply = await reply
        path, name, kind, size = reply
        return FinishedUpload(FileRef(path), name, kind, size)
