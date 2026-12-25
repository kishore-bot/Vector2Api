"""Resumable uploads following tus 1.0.0 core (https://tus.io/protocols/resumable-upload).
Not built: the checksum, expiration and concatenation extensions. The file
path is given in a `Vector-Path` header, since tus metadata is not used here.

Bytes are staged in a private folder, outside `Storage`, because `Storage` has
no append. Staged files have random names, are made with O_EXCL and mode 0600,
and are removed when the upload finishes, aborts or expires. The last byte
writes the file through `Storage.put` under the tenant's quota.

    POST   /uploads         Upload-Length, Vector-Path  -> 201 Location
    HEAD   /uploads/{id}    -> Upload-Offset
    PATCH  /uploads/{id}    Upload-Offset, application/offset+octet-stream -> 204
    DELETE /uploads/{id}    -> 204
    OPTIONS /uploads        -> Tus-Version, Tus-Max-Size

Limits: `files.upload_max_bytes` per file, `files.uploads_per_tenant` open per
tenant, and a fixed cap of all open uploads in this process.
"""

import asyncio
import os
import secrets
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path

from vector2.core.errors import Forbidden, Invalid, NotFound, Overloaded, VectorError
from vector2.files.http import Reply, problem
from vector2.files.quota import Quotas
from vector2.files.settings import FilesSettings
from vector2.files.webdav import DavRequest
from vector2.storage.port import FileRef, TooLarge
from vector2.storage import paths

TUS_VERSION = "1.0.0"
MAX_OPEN = 4096
CHUNK = 64 * 1024
_CONTENT_TYPE = "application/offset+octet-stream"


@dataclass(slots=True)
class _Session:
    tenant: str
    path: str
    length: int
    offset: int
    staged: Path
    created: float
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)


class Uploads:
    """Open uploads of this process. Their ids are random and not guessable."""

    def __init__(self, folder: Path, settings: FilesSettings, *, quotas: Quotas,
                 clock: Callable[[], float] = time.monotonic):
        self._folder = folder
        self._settings = settings
        self._quotas = quotas
        self._clock = clock
        self._sessions: dict[str, _Session] = {}
        folder.mkdir(parents=True, exist_ok=True)
        # Sessions live only in memory, so staged files left by an earlier run are orphans.
        for stale in folder.glob("*.part"):
            stale.unlink(missing_ok=True)

    async def handle(self, storage, caller, request: DavRequest, *, prefix: str = "/uploads") -> Reply:
        """Runs one tus request for `caller`. Errors come back as replies."""
        method = request.method.upper()
        try:
            if "files:write" not in caller.permissions:
                raise Forbidden("resumable uploads need the files:write permission")
            if method == "OPTIONS":
                return Reply(200, {"tus-version": TUS_VERSION, "tus-max-size": str(self._settings.upload_max_bytes)})
            if request.headers.get("tus-resumable", TUS_VERSION) != TUS_VERSION:
                return Reply(412, {"tus-version": TUS_VERSION}, b"E_VERSION: send Tus-Resumable: 1.0.0\n")
            self._expire()
            upload_id = _id_of(prefix, request.target)
            if upload_id is None:
                if method != "POST":
                    return Reply(405, {"allow": "OPTIONS, POST"}, b"E_METHOD: use POST to create an upload\n")
                return await self._create(storage, caller, prefix, request)
            if method == "HEAD":
                return self._head(caller, upload_id)
            if method == "PATCH":
                return await self._patch(storage, caller, upload_id, prefix, request)
            if method == "DELETE":
                await self._abort(caller, upload_id)
                return Reply(204, {"tus-resumable": TUS_VERSION})
            return Reply(405, {"allow": "OPTIONS, HEAD, PATCH, DELETE"}, b"E_METHOD: this method is not supported\n")
        except VectorError as exc:
            return problem(exc, {"tus-resumable": TUS_VERSION})

    async def _create(self, storage, caller, prefix: str, request: DavRequest) -> Reply:
        text = request.headers.get("upload-length")
        if text is None or not text.isdigit():
            raise Invalid("Upload-Length must be the size in bytes")
        length = int(text)
        if length < 1:
            raise Invalid("an upload needs at least one byte")
        if length > self._settings.upload_max_bytes:
            raise TooLarge(f"the upload is bigger than {self._settings.upload_max_bytes} bytes")
        path = paths.clean_path(request.headers.get("vector-path", ""))

        def tenant_open() -> list[_Session]:
            return [s for s in self._sessions.values() if s.tenant == caller.tenant]

        # Every open upload of the tenant reserves its full length against the quota.
        # The guard holds the tenant lock, so the counts, the check and the new session
        # are one step: they are read inside it, after any other start of this tenant.
        async with self._quotas.guard(storage, caller.tenant, lambda: sum(s.length for s in tenant_open()) + length):
            if len(tenant_open()) >= self._settings.uploads_per_tenant:
                raise Overloaded("this tenant has too many open uploads. Finish or cancel one first")
            if len(self._sessions) >= MAX_OPEN:
                raise Overloaded("too many uploads are open on this server. Try again later")
            upload_id = secrets.token_urlsafe(24)
            staged = self._folder / f"{upload_id}.part"
            fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            os.close(fd)
            self._sessions[upload_id] = _Session(caller.tenant, path, length, 0, staged, self._clock())
        return Reply(201, {"location": f"{prefix}/{upload_id}", "tus-resumable": TUS_VERSION})

    def _head(self, caller, upload_id: str) -> Reply:
        session = self._own(caller, upload_id)
        return Reply(200, {"upload-offset": str(session.offset), "cache-control": "no-store",
                           "tus-resumable": TUS_VERSION})

    async def _patch(self, storage, caller, upload_id: str, prefix: str, request: DavRequest) -> Reply:
        session = self._own(caller, upload_id)
        if request.headers.get("content-type", "").split(";")[0].strip() != _CONTENT_TYPE:
            return Reply(415, {"tus-resumable": TUS_VERSION}, b"E_TYPE: send application/offset+octet-stream\n")
        text = request.headers.get("upload-offset", "")
        if not text.isdigit():
            raise Invalid("Upload-Offset must be a number")
        if request.body is None:
            raise Invalid("PATCH needs a body")
        async with session.lock:
            if int(text) != session.offset:
                return Reply(409, {"upload-offset": str(session.offset), "tus-resumable": TUS_VERSION},
                             b"E_OFFSET: Upload-Offset does not match the stored offset\n")
            async for chunk in request.body:
                if session.offset + len(chunk) > session.length:
                    raise TooLarge("the body is longer than Upload-Length")
                await asyncio.to_thread(_append, session.staged, bytes(chunk))
                session.offset += len(chunk)
            if session.offset == session.length:
                await self._finish(storage, caller, upload_id, session)
                return Reply(204, {"upload-offset": str(session.offset), "vector-path": session.path,
                                   "tus-resumable": TUS_VERSION})
        return Reply(204, {"upload-offset": str(session.offset), "tus-resumable": TUS_VERSION})

    async def _finish(self, storage, caller, upload_id: str, session: _Session) -> None:
        ref = FileRef(session.path)

        async def growth() -> int:
            return session.length - (await storage.size(ref) if await storage.exists(ref) else 0)

        try:
            async with self._quotas.guard(storage, caller.tenant, growth):
                await storage.put(session.path, _read_chunks(session.staged))
        finally:
            self._drop(upload_id)

    async def _abort(self, caller, upload_id: str) -> None:
        self._own(caller, upload_id)
        self._drop(upload_id)

    def _own(self, caller, upload_id: str) -> _Session:
        """The session, when it belongs to the caller's tenant. Others get the same
        'not found' as a missing id, so ids cannot be probed across tenants."""
        session = self._sessions.get(upload_id)
        if session is None or session.tenant != caller.tenant:
            raise NotFound("there is no such upload")
        return session

    def _drop(self, upload_id: str) -> None:
        session = self._sessions.pop(upload_id, None)
        if session is not None:
            try:
                session.staged.unlink()
            except FileNotFoundError:
                pass

    def _expire(self) -> None:
        now = self._clock()
        for upload_id, session in list(self._sessions.items()):
            if now - session.created > self._settings.upload_ttl_seconds:
                self._drop(upload_id)


def _id_of(prefix: str, target: str) -> str | None:
    """The upload id in a URL, or None when the URL is the collection itself."""
    path = target.split("?", 1)[0]
    if path.rstrip("/") == prefix:
        return None
    if not path.startswith(prefix + "/"):
        raise NotFound("this path is not under the uploads folder")
    rest = path[len(prefix) + 1:].strip("/")
    if not rest or "/" in rest:
        raise NotFound("there is no such upload")
    return rest


def _append(path: Path, data: bytes) -> None:
    with open(path, "ab") as handle:
        handle.write(data)


def _read_chunks(path: Path):
    with open(path, "rb") as handle:
        while chunk := handle.read(CHUNK):
            yield chunk
