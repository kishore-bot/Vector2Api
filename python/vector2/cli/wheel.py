"""Verify the local Vector2API Linux wheel without extracting its contents."""

import argparse
import base64
import csv
from email.parser import BytesParser
from hashlib import file_digest
import io
from pathlib import Path, PurePosixPath
import re
import stat
from zipfile import BadZipFile, ZipFile

from vector2.core.errors import CliError


TAG = "cp315-cp315-manylinux_2_39_x86_64"
HEADERS = {"native/include/vector2.h", "native/include/vector2.hpp"}
_MAX_WHEEL = 128 * 1024 * 1024
_MAX_MEMBERS = 2048
_MAX_METADATA = 1024 * 1024


def inspect_wheel(path: Path) -> str:
    """Validate the expected tags, native ABI, headers and hashes, then return SHA-256."""
    name = re.fullmatch(rf"vector2api-([\w.]+)-{TAG}\.whl", path.name, re.ASCII)
    if name is None:
        raise CliError(f"Build the Vector2API wheel with tag {TAG}.")
    dist = f"vector2api-{name[1]}.dist-info"
    record = f"{dist}/RECORD"
    try:
        with path.open("rb") as raw:
            raw.seek(0, io.SEEK_END)
            if raw.tell() > _MAX_WHEEL:
                raise CliError("Use a Vector2API wheel within 128 MiB.")
            with ZipFile(raw) as wheel:
                members = _members(wheel, dist)
                _validate_metadata(wheel, dist, name[1])
                _validate_records(wheel, record, members)
                _validate_native(wheel, members)
            raw.seek(0)
            return file_digest(raw, "sha256").hexdigest()
    except (OSError, BadZipFile, UnicodeError, RuntimeError, csv.Error, NotImplementedError):
        raise CliError("Rebuild the wheel. Its archive or metadata cannot be read.") from None


def _members(wheel: ZipFile, dist: str) -> dict:
    entries = wheel.infolist()
    if len(entries) > _MAX_MEMBERS or sum(entry.file_size for entry in entries) > _MAX_WHEEL:
        raise CliError("Keep the wheel contents within their size limits.")
    members = {}
    for entry in entries:
        name = entry.filename
        posix = PurePosixPath(name)
        if (posix.is_absolute() or ".." in posix.parts or posix.as_posix() != name or "\\" in name
                or name in members or entry.is_dir() or stat.S_ISLNK(entry.external_attr >> 16)):
            raise CliError("Build the wheel with distinct regular files and canonical relative names.")
        if name not in HEADERS and posix.parts[0] not in {"vector2", dist}:
            raise CliError("Remove files outside the Vector2API package and its SDK headers.")
        members[name] = entry
    required = HEADERS | {f"{dist}/{member}" for member in ("METADATA", "WHEEL", "RECORD")}
    required |= {"vector2/__init__.py"}
    if not required.issubset(members):
        raise CliError("Include the Vector2API package, wheel metadata and both SDK headers.")
    return members


def _read_metadata(wheel: ZipFile, name: str) -> bytes:
    if wheel.getinfo(name).file_size > _MAX_METADATA:
        raise CliError("Keep wheel metadata within 1 MiB.")
    return wheel.read(name)


def _validate_metadata(wheel: ZipFile, dist: str, version: str) -> None:
    parser = BytesParser()
    metadata = parser.parsebytes(_read_metadata(wheel, f"{dist}/METADATA"))
    if metadata.get_all("Name") != ["vector2api"] or metadata.get_all("Version") != [version]:
        raise CliError("Make the METADATA name and version match the wheel filename.")
    info = parser.parsebytes(_read_metadata(wheel, f"{dist}/WHEEL"))
    if info.get_all("Tag") != [TAG] or info.get_all("Root-Is-Purelib") != ["false"]:
        raise CliError("Build a native wheel with matching WHEEL platform and Python tags.")


def _validate_records(wheel: ZipFile, record: str, members: dict) -> None:
    entries = csv.reader(io.StringIO(_read_metadata(wheel, record).decode("utf-8"), newline=""), strict=True)
    seen = set()
    for row in entries:
        if len(row) != 3 or row[0] not in members or row[0] in seen:
            raise CliError("List each wheel member exactly once in RECORD.")
        name, checksum, size = row
        seen.add(name)
        if name == record:
            if checksum or size:
                raise CliError("Leave the RECORD entry's own digest and size empty.")
            continue
        with wheel.open(name) as data:
            digest = file_digest(data, "sha256").digest()
        expected = base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")
        if size != str(members[name].file_size) or checksum != f"sha256={expected}":
            raise CliError("Rebuild the wheel. A member's RECORD digest or length differs.")
    if seen != members.keys():
        raise CliError("Regenerate RECORD with every wheel member.")


def _validate_native(wheel: ZipFile, members: dict) -> None:
    libraries = [name for name in members if name.endswith(".so")]
    if len(libraries) != 1 or not re.fullmatch(r"vector2/_native\.cpython-315-[^/]+\.so", libraries[0]):
        raise CliError("Include one native CPython 3.15 extension in the wheel.")
    with wheel.open(libraries[0]) as library:
        header = library.read(20)
    if not header.startswith(b"\x7fELF\x02\x01\x01") or header[16:20] != b"\x03\0\x3e\0":
        raise CliError("Build the native extension as a 64-bit x86 Linux shared library.")


def main() -> int:
    """Print a checksum for a verified wheel in local build tooling."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wheel", type=Path)
    args = parser.parse_args()
    try:
        print(inspect_wheel(args.wheel))
    except CliError as error:
        parser.exit(1, f"{error}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
