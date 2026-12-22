"""Multipart form uploads, streamed to disk with size limits.

File bytes go straight to a new file with a random name, opened with O_EXCL
and mode 0600. The client's file name is kept as text only and never used as a
path. Any failure removes the files written so far.
"""

import os
import re
import secrets
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path

from vector2.core.errors import Invalid, VectorError

BOUNDARY_MAX = 70
_BOUNDARY = re.compile(r"[A-Za-z0-9'()+_,\-./:=? ]{1,70}")
_PARAM = {
    "name": re.compile(r'(?<![\w-])name="((?:[^"\\]|\\.)*)"'),
    "filename": re.compile(r'(?<![\w-])filename="((?:[^"\\]|\\.)*)"'),
}


class TooLarge(VectorError):
    """A part, the upload or the number of parts is over its limit."""

    status = 413
    code = "E_TOO_LARGE"


@dataclass(frozen=True, slots=True, kw_only=True)
class Limits:
    max_file: int = 25 * 1024 * 1024
    max_total: int = 100 * 1024 * 1024
    max_parts: int = 20
    max_field: int = 64 * 1024
    max_header: int = 8 * 1024


def limits_from(settings) -> Limits:
    """Build from an `UploadSettings` (see vector2.web.settings)."""
    return Limits(max_file=settings.max_file_bytes, max_total=settings.max_total_bytes,
                  max_parts=settings.max_parts, max_field=settings.max_field_bytes)


@dataclass(frozen=True, slots=True)
class Upload:
    """One stored file. `path` is random; `filename` is what the client sent, cleaned."""

    field: str
    filename: str
    path: Path
    size: int
    content_type: str | None


@dataclass(slots=True)
class Form:
    files: list[Upload] = field(default_factory=list)
    values: dict[str, str] = field(default_factory=dict)


def boundary_of(content_type: str | None) -> str:
    """The boundary from a multipart Content-Type. Raises Invalid when it is missing or odd."""
    if not content_type or "multipart/form-data" not in content_type.lower():
        raise Invalid("Send the form as multipart/form-data")
    for part in content_type.split(";")[1:]:
        name, _, value = part.strip().partition("=")
        if name.strip().lower() == "boundary":
            value = value.strip()
            if len(value) >= 2 and value[0] == value[-1] == '"':
                value = value[1:-1]
            if not _BOUNDARY.fullmatch(value) or value.endswith(" "):
                raise Invalid("The multipart boundary is not valid")
            return value
    raise Invalid("The multipart Content-Type has no boundary")


def safe_name(filename: str) -> str:
    """The last part of a client's file name, with control characters removed.
    It is never used as a path."""
    base = re.split(r"[/\\]", filename)[-1]
    base = "".join(ch for ch in base if ch >= " " and ch != "\x7f").strip()[:255]
    return base if base not in ("", ".", "..") else "upload"


def _param(line: str, name: str) -> str | None:
    found = _PARAM[name].search(line)
    if found is None:
        return None
    return re.sub(r"\\(.)", r"\1", found.group(1))


class _Source:
    """Pulls chunks from the body on demand."""

    def __init__(self, chunks: Iterable[bytes]):
        self._chunks: Iterator[bytes] = iter(chunks)
        self.buffer = bytearray()

    def more(self) -> bool:
        try:
            chunk = next(self._chunks)
        except StopIteration:
            return False
        self.buffer += chunk
        return True


def read_multipart(chunks: Iterable[bytes], boundary: str, folder: Path, limits: Limits = Limits()) -> Form:
    """Read a multipart body into `folder`. Files are written as they arrive."""
    if not _BOUNDARY.fullmatch(boundary):
        raise Invalid("The multipart boundary is not valid")
    opening = b"--" + boundary.encode("ascii")
    delimiter = b"\r\n" + opening
    source = _Source(chunks)
    form = Form()
    total = 0
    try:
        while len(source.buffer) < len(opening) + 2:
            if not source.more():
                raise Invalid("The form body ends before its first boundary")
        if not source.buffer.startswith(opening):
            raise Invalid("The form body does not start with its boundary")
        del source.buffer[: len(opening)]
        while True:
            while len(source.buffer) < 2:
                if not source.more():
                    raise Invalid("The form body ends before its closing boundary")
            ending = bytes(source.buffer[:2])
            del source.buffer[:2]
            if ending == b"--":
                return form
            if ending != b"\r\n":
                raise Invalid("The form body has a bad boundary line")
            if len(form.files) + len(form.values) >= limits.max_parts:
                raise TooLarge(f"A form may have at most {limits.max_parts} parts")
            head_end = source.buffer.find(b"\r\n\r\n")
            while head_end == -1:
                if len(source.buffer) > limits.max_header:
                    raise Invalid("A part's headers are too long")
                if not source.more():
                    raise Invalid("A part's headers are not finished")
                head_end = source.buffer.find(b"\r\n\r\n")
            name, filename, content_type = _part_headers(bytes(source.buffer[:head_end]), limits)
            del source.buffer[: head_end + 4]
            if filename is None:
                value = bytearray()
                total = _body(source, delimiter, total, limits, value.extend, limits.max_field)
                try:
                    form.values[name] = value.decode("utf-8")
                except UnicodeDecodeError as error:
                    raise Invalid(f"The field {name!r} is not UTF-8") from error
            else:
                path, handle = _create(folder)
                try:
                    with handle:
                        written = _Written()
                        total = _body(source, delimiter, total, limits, handle.write, limits.max_file, written)
                except BaseException:
                    _remove(path)
                    raise
                form.files.append(Upload(name, safe_name(filename), path, written.size, content_type))
    except BaseException:
        for upload in form.files:
            _remove(upload.path)
        raise


class _Written:
    def __init__(self):
        self.size = 0


def _body(source: _Source, delimiter: bytes, total: int, limits: Limits, write, cap: int,
          written: _Written | None = None) -> int:
    """Copy one part's bytes to `write` until the delimiter. Returns the new total."""
    keep = len(delimiter) - 1
    size = 0
    while True:
        at = source.buffer.find(delimiter)
        if at != -1:
            piece = bytes(source.buffer[:at])
            del source.buffer[: at + len(delimiter)]
        elif len(source.buffer) > keep:
            cut = len(source.buffer) - keep
            piece = bytes(source.buffer[:cut])
            del source.buffer[:cut]
        else:
            piece = b""
        if piece:
            size += len(piece)
            total += len(piece)
            if size > cap:
                raise TooLarge(f"A part is larger than {cap} bytes")
            if total > limits.max_total:
                raise TooLarge(f"The form is larger than {limits.max_total} bytes")
            write(piece)
        if at != -1:
            if written is not None:
                written.size = size
            _after_delimiter(source)
            return total
        if not source.more():
            raise Invalid("The form body has no closing boundary")


def _after_delimiter(source: _Source) -> None:
    """Check the two bytes after a boundary are `--` or CRLF. Leave them in the buffer."""
    while len(source.buffer) < 2:
        if not source.more():
            raise Invalid("The form body ends after a boundary")
    if bytes(source.buffer[:2]) not in (b"--", b"\r\n"):
        raise Invalid("The form body has a bad boundary line")


def _part_headers(raw: bytes, limits: Limits) -> tuple[str, str | None, str | None]:
    if len(raw) > limits.max_header or b"\x00" in raw:
        raise Invalid("A part's headers are not valid")
    try:
        lines = raw.decode("utf-8").split("\r\n")
    except UnicodeDecodeError as error:
        raise Invalid("A part's headers are not UTF-8") from error
    disposition = None
    content_type = None
    for line in lines:
        key, _, value = line.partition(":")
        if key.strip().lower() == "content-disposition":
            disposition = value
        elif key.strip().lower() == "content-type":
            content_type = value.strip()[:255]
    if disposition is None or "form-data" not in disposition.lower():
        raise Invalid("A part has no form-data Content-Disposition")
    name = _param(disposition, "name")
    if not name:
        raise Invalid("A part has no field name")
    return name, _param(disposition, "filename"), content_type


def _create(folder: Path):
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / secrets.token_hex(16)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags, 0o600)
    return path, os.fdopen(fd, "wb")


def _remove(path: Path) -> None:
    try:
        path.unlink()
    except FileNotFoundError:
        pass
