"""The reply shape shared by the WebDAV and resumable-upload dispatchers, and
HTTP Range handling (RFC 9110, section 14). Transport-neutral: a route turns a
`Reply` into a response."""

import mimetypes
import re
from collections.abc import AsyncIterable, AsyncIterator
from dataclasses import dataclass, field

from vector2.core.errors import Invalid, VectorError


@dataclass(frozen=True, slots=True)
class Reply:
    status: int
    headers: dict[str, str] = field(default_factory=dict)
    body: bytes | AsyncIterator[bytes] = b""


def problem(exc: VectorError, headers: dict[str, str] | None = None) -> Reply:
    """A typed error as a reply. The message is for the client; it holds no secret."""
    text = f"{exc.code}: {exc}\n".encode()
    return Reply(exc.status, {"content-type": "text/plain; charset=utf-8", **(headers or {})}, text)


# Types a browser shows without running code. Anything else is saved as a file.
INLINE_TYPES = frozenset({"image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "text/plain"})
# No script, no plugin, an origin of its own: an uploaded page cannot act as the API.
SANDBOX = "default-src 'none'; style-src 'unsafe-inline'; sandbox"


def download_headers(name: str) -> dict[str, str]:
    """The type and safety headers of a stored file served under the API's origin.
    The file was uploaded by a client, so it may hold HTML or SVG with a script."""
    kind = mimetypes.guess_type(name)[0] or "application/octet-stream"
    headers = {"content-type": kind, "x-content-type-options": "nosniff", "content-security-policy": SANDBOX}
    if kind not in INLINE_TYPES and not kind.startswith(("audio/", "video/")):
        headers["content-disposition"] = "attachment"
    return headers


class RangeNotSatisfiable(VectorError):
    status = 416
    code = "E_RANGE"


_SPEC = re.compile(r"\s*(\d*)\s*-\s*(\d*)\s*")


def parse_range(header: str | None, size: int) -> tuple[int, int] | None:
    """The inclusive (start, end) of a single `bytes=` range, or None to send
    the whole file. None also covers a header this module does not serve: an
    unknown unit, several ranges, or bad syntax (RFC 9110 lets a server ignore
    those). Raises `RangeNotSatisfiable` when the range is past the end."""
    if not header:
        return None
    unit, _, spec = header.strip().partition("=")
    if unit.strip().lower() != "bytes" or "," in spec:
        return None
    found = _SPEC.fullmatch(spec)
    if found is None or (found.group(1) == "" and found.group(2) == ""):
        return None
    first, last = found.group(1), found.group(2)
    if size == 0:
        raise RangeNotSatisfiable("the file is empty, so no range fits")
    if first == "":
        suffix = int(last)
        if suffix == 0:
            raise RangeNotSatisfiable("a suffix range needs at least one byte")
        return max(size - suffix, 0), size - 1
    start = int(first)
    if start >= size:
        raise RangeNotSatisfiable(f"the file has {size} bytes")
    end = min(int(last), size - 1) if last else size - 1
    if end < start:
        return None
    return start, end


async def slice_stream(chunks: AsyncIterable[bytes], start: int, end: int) -> AsyncIterator[bytes]:
    """The bytes `start` to `end` (inclusive) of a stream, without holding the file."""
    if start < 0 or end < start:
        raise Invalid("the byte range is not valid")
    pos = 0
    want_end = end + 1
    async for chunk in chunks:
        lo, hi = pos, pos + len(chunk)
        pos = hi
        if hi <= start:
            continue
        if lo >= want_end:
            break
        yield chunk[max(start - lo, 0):min(want_end - lo, len(chunk))]
