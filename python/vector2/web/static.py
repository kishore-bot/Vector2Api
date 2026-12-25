"""Files of one folder, served as they are:

    app = App(Static("public", path="/assets"), Orders)

`public/app.3f9a2b1c.js` is then `GET /assets/app.3f9a2b1c.js`, without a token.
Only files inside the folder are served: no `..`, no names that start with a
dot, and no link that leads out of the folder. A name with a hash is cached for
a year; every other file is checked again with its ETag.
"""

import asyncio
import mimetypes
import re
import stat
import sys
from collections.abc import AsyncIterator
from dataclasses import dataclass
from pathlib import Path

from vector2.core.errors import StartupError
from vector2.core.reply import Reply, Request
from vector2.core.unit import raw, unit
from vector2.files.http import RangeNotSatisfiable, parse_range

CHUNK = 64 * 1024
# `app.3f9a2b1c.js` or `app-3f9a2b1c.css`: eight or more hex digits, one of them a number.
_HASHED = re.compile(r"[.-](?=[0-9a-f]*[0-9])[0-9a-f]{8,}\.[A-Za-z0-9]+$")
_FOREVER = "public, max-age=31536000, immutable"


@dataclass(frozen=True, slots=True)
class _File:
    path: Path
    size: int
    etag: str
    kind: str


def Static(folder: str, *, path: str = "/static") -> type:
    """The unit that serves `folder`, which is next to the file that calls this."""
    caller = sys._getframe(1).f_globals.get("__file__")
    root = Path(caller).parent / folder if caller else Path(folder)
    if not root.is_dir():
        raise StartupError(f"Static({folder!r}): there is no folder {root.name!r} next to the app. Make it")
    if path == "/" or not path.startswith("/"):
        raise StartupError(f"Static({folder!r}): path= starts with / and is not / alone, such as /assets")
    root = root.resolve()

    class Files:
        @raw("GET", "/{file:*}", public=True)
        async def get(self, request: Request) -> Reply:
            found = await asyncio.to_thread(_find, root, request.params[0])
            return _missing() if found is None else await _answer(found, request)

    Files.__name__ = Files.__qualname__ = "Static" + re.sub(r"\W", "_", path)
    return unit(path=path)(Files)


def _find(root: Path, name: str) -> _File | None:
    # The router has already refused `..`, `\` and NUL. A colon is a drive or a
    # second stream on Windows.
    if any(part.startswith(".") or ":" in part for part in name.split("/")):
        return None
    try:
        target = (root / name).resolve(strict=True)
        # A link may point anywhere, so the rules hold for where it leads.
        inside = target.relative_to(root)
        found = target.stat()
    except (OSError, ValueError):
        return None
    if not stat.S_ISREG(found.st_mode) or any(part.startswith(".") for part in inside.parts):
        return None
    kind, packed = mimetypes.guess_type(name)
    # `x.css.gz` is the packed bytes, not a style sheet.
    kind = "application/octet-stream" if packed or kind is None else kind
    if kind.startswith("text/") or kind == "application/javascript":
        kind += "; charset=utf-8"
    return _File(target, found.st_size, f'"{found.st_mtime_ns:x}-{found.st_size:x}"', kind)


def _missing() -> Reply:
    return Reply.json({"error": {"code": "E_NOT_FOUND", "message": "not found"}}, status=404)


def _matches(header: str | None, etag: str) -> bool:
    """`If-None-Match`: a list of tags or `*`. The weak mark does not matter here."""
    if header is None:
        return False
    tags = [tag.strip().removeprefix("W/") for tag in header.split(",")]
    return "*" in tags or etag in tags


async def _answer(file: _File, request: Request) -> Reply:
    headers = [
        ("etag", file.etag),
        ("cache-control", _FOREVER if _HASHED.search(file.path.name) else "no-cache"),
        ("accept-ranges", "bytes"),
    ]
    if _matches(request.header("if-none-match"), file.etag):
        return Reply(304, tuple(headers))
    headers.append(("content-type", file.kind))
    status, start, end = 200, 0, file.size - 1
    # `If-Range` with another tag means the client has parts of an older file.
    if request.header("if-range") in (None, file.etag) and request.method == "GET":
        try:
            wanted = parse_range(request.header("range"), file.size)
        except RangeNotSatisfiable:
            return Reply(416, (("content-range", f"bytes */{file.size}"),))
        if wanted is not None:
            status, (start, end) = 206, wanted
            headers.append(("content-range", f"bytes {start}-{end}/{file.size}"))
    length = end - start + 1
    headers.append(("content-length", str(length)))
    body = b"" if request.method == "HEAD" else _chunks(file.path, start, length)
    return Reply(status, tuple(headers), body)


async def _chunks(path: Path, start: int, length: int) -> AsyncIterator[bytes]:
    """At most `length` bytes from `start`, one chunk in memory at a time."""
    handle = await asyncio.to_thread(path.open, "rb")
    try:
        await asyncio.to_thread(handle.seek, start)
        while length > 0:
            chunk = await asyncio.to_thread(handle.read, min(CHUNK, length))
            if not chunk:
                return
            length -= len(chunk)
            yield chunk
    finally:
        handle.close()
