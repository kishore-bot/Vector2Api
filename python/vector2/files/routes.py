"""The HTTP routes of the file features: WebDAV, resumable uploads (tus) and
download links. `file_units` makes them from `[files]` in vector.toml, and the
app serves them with its own units. An app with none of the flags set gets no
route and no work from here.

Each unit is a class made here, so the settings and the quota of this app sit
in its closure. The engine matches one segment per `{name}` and has no
catch-all, so a path of up to MAX_DEPTH segments gets one route per depth. A
handler reads the path from the request, not from the route parameters.

A raw route returns one `Reply` and cannot stream, so a download is read into
memory. The size is bounded by `[storage] max_size`.
"""

import mimetypes
from collections.abc import AsyncIterable, AsyncIterator
from typing import Any
from urllib.parse import parse_qs

from vector2.core.errors import VectorError
from vector2.core.reply import ENGINE_HEADERS, Reply, Request
from vector2.data import batch
from vector2.core.unit import raw, unit
from vector2.files.http import RangeNotSatisfiable, parse_range, problem
from vector2.files.http import Reply as FileReply
from vector2.files.quota import Quotas
from vector2.files.settings import FilesSettings
from vector2.storage import Storage
from vector2.storage.settings import StorageSettings

MAX_DEPTH = 8
DAV_METHODS = ("OPTIONS", "PROPFIND", "GET", "HEAD", "PUT", "DELETE", "MKCOL", "MOVE", "COPY")
TUS_METHODS = ("OPTIONS", "POST", "HEAD", "PATCH", "DELETE")


def file_units(config: Any) -> tuple[type, ...]:
    """The unit classes to add to the app, from `[files]` of `config`. Empty when no route is on."""
    if "files" not in config.sections:
        return ()
    settings = config.read("files", FilesSettings)
    if not (settings.webdav or settings.resumable or settings.links):
        return ()
    storage = config.read("storage", StorageSettings) if "storage" in config.sections else StorageSettings()
    quotas = Quotas(settings.quota_bytes)
    units: list[type] = []
    if settings.webdav:
        units.append(_webdav_unit(settings, quotas))
    if settings.resumable:
        units.append(_tus_unit(settings, quotas, config.folder))
    if settings.links:
        units.append(_links_unit(storage.link_prefix))
    return tuple(units)


# ---- Shared helpers -----------------------------------------------------------------------------


def _segments(depth: int) -> str:
    """The route pattern for a path of `depth` segments below the unit."""
    return "/" if depth == 0 else "/" + "/".join("{s%d}" % i for i in range(1, depth + 1))


def _forward(serve):
    """A raw method that hands the request to `serve`. Each route needs its own
    function, since the engine marks the function it is given."""

    async def route(self, request: Request) -> Reply:
        return await serve(self, request)

    return route


def _headers(request: Request) -> dict[str, str]:
    return {name.decode("latin-1"): value.decode("latin-1") for name, value in request.headers}


async def _chunks(data: bytes) -> AsyncIterator[bytes]:
    if data:
        yield data


async def _bytes_of(body: bytes | AsyncIterable[bytes]) -> bytes:
    if isinstance(body, bytes):
        return body
    return b"".join([chunk async for chunk in body])


async def _answer(reply: FileReply) -> Reply:
    """A `files.http.Reply` as the engine's `Reply`. The engine sets its own
    Content-Length, so that header is dropped here."""
    body = await _bytes_of(reply.body)
    headers = tuple(
        (name.lower(), value) for name, value in reply.headers.items() if name.lower() not in ENGINE_HEADERS
    )
    return Reply(reply.status, headers, body)


# ---- WebDAV -------------------------------------------------------------------------------------


def _webdav_unit(settings: FilesSettings, quotas: Quotas) -> type:
    from vector2.files.webdav import DavRequest, handle

    prefix = settings.webdav_prefix

    class WebDav:
        files: Storage

    async def serve(self, request: Request) -> Reply:
        dav = DavRequest(request.method, request.path, _headers(request), _chunks(request.body),
                         request.header("host"))
        with batch.caller_request(request.caller):
            reply = await handle(self.files, request.caller, dav, quotas=quotas, prefix=prefix)
        return await _answer(reply)

    for depth in range(MAX_DEPTH + 1):
        for method in DAV_METHODS:
            name = f"dav_{method.lower()}_{depth}"
            setattr(WebDav, name, raw(method, _segments(depth))(_forward(serve)))
    return unit(path=prefix)(WebDav)


# ---- Resumable uploads (tus) --------------------------------------------------------------------


def _tus_unit(settings: FilesSettings, quotas: Quotas, folder: Any) -> type:
    from vector2.files.resumable import Uploads
    from vector2.files.webdav import DavRequest

    prefix = settings.uploads_prefix
    uploads = Uploads(folder / ".vector" / "uploads", settings, quotas=quotas)

    class Tus:
        files: Storage

    async def serve(self, request: Request) -> Reply:
        dav = DavRequest(request.method, request.path, _headers(request), _chunks(request.body),
                         request.header("host"))
        with batch.caller_request(request.caller):
            reply = await uploads.handle(self.files, request.caller, dav, prefix=prefix)
        return await _answer(reply)

    for depth in (0, 1):
        for method in TUS_METHODS:
            name = f"tus_{method.lower()}_{depth}"
            setattr(Tus, name, raw(method, _segments(depth))(_forward(serve)))
    return unit(path=prefix)(Tus)


# ---- Signed links and share links ---------------------------------------------------------------


async def _download(open_, query: str, request: Request) -> Reply:
    """Serves the file that `open_` checks and opens. Forged, changed and expired
    links raise `Forbidden` from `open_`, which is answered as a 403."""
    try:
        data = await _bytes_of(open_())
    except VectorError as exc:
        return await _answer(problem(exc))
    name = parse_qs(query).get("p", [""])[0]
    kind = mimetypes.guess_type(name)[0] or "application/octet-stream"
    size = len(data)
    try:
        span = parse_range(request.header("range"), size)
    except RangeNotSatisfiable as exc:
        return await _answer(problem(exc, {"content-range": f"bytes */{size}", "accept-ranges": "bytes"}))
    headers = {"accept-ranges": "bytes", "content-type": kind}
    if span is None:
        return await _answer(FileReply(200, headers, data))
    start, end = span
    headers["content-range"] = f"bytes {start}-{end}/{size}"
    return await _answer(FileReply(206, headers, data[start:end + 1]))


def _links_unit(link_prefix: str) -> type:
    class Links:
        files: Storage

    @raw("GET", "/", public=True)
    async def link(self, request: Request) -> Reply:
        # The signature covers the prefix as the link was made, so it is put back as it was.
        url = f"{link_prefix}?{request.query}"
        return await _download(lambda: self.files.open_link(url), request.query, request)

    @raw("GET", "/share", public=True)
    async def share(self, request: Request) -> Reply:
        url = f"{link_prefix}/share?{request.query}"
        return await _download(lambda: self.files.open_share(url), request.query, request)

    Links.link = link
    Links.share = share
    return unit(path=link_prefix)(Links)
