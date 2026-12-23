"""Immutable, ordered schema snapshots shared by dev and deployment."""

import hashlib
import json
import os
import re
lazy import tempfile
from dataclasses import dataclass
from pathlib import Path

from vector2.core.errors import CliError
from .catalog import HISTORY, KEYS
from .plan import Snapshot, plan

_LIMIT = 4 * 1024 * 1024


def digest(value) -> str:
    """Hash canonical JSON independently of platform line endings."""
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


@dataclass(frozen=True)
class Revision:
    """A checked link in the project history."""

    version: int
    name: str
    schema: Snapshot
    renames: dict[str, str]
    checksum: str

    def reverse(self):
        """Translate original names into names for the inverse operation."""
        result = {}
        for source, target in self.renames.items():
            table, dot, field = source.partition(".")
            if dot:
                result[f"{self.renames.get(table, table)}.{target}"] = field
            else:
                result[target] = table
        return result


def _revision(data, previous):
    if (data["format"] != 1 or data["version"] != len(previous) + 1
            or data["parent"] != (previous[-1].checksum if previous else "")
            or not re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", data["name"])
            or KEYS not in data["schema"] or HISTORY in data["schema"]):
        raise CliError("invalid migration order, name or schema. Restore the original migration files")
    return Revision(data["version"], data["name"], data["schema"], data["renames"], digest(data))


def read(folder: Path) -> list[Revision]:
    """Read a bounded chain and reject gaps, duplicates and edited files."""
    files = []
    for path in folder.glob("*.json"):
        files.append(path)
        if len(files) > 1000:
            raise CliError("too many migration files, consolidate history before continuing")
    result = []
    total = 0
    for path in sorted(files):
        try:
            with path.open("rb") as stream:
                raw = stream.read(_LIMIT + 1)
            total += len(raw)
            if len(raw) > _LIMIT or total > 16 * _LIMIT:
                raise CliError("migration history too large, consolidate it before continuing")
            data = json.loads(raw)
            checksum = data.pop("checksum")
            revision = _revision(data, result)
            if checksum != revision.checksum or path.name != _filename(revision):
                raise CliError(f"checksum or filename mismatch in {path.name}, restore the original")
            result.append(revision)
        except (ValueError, KeyError, TypeError, AttributeError, RecursionError) as error:
            raise CliError(f"invalid migration {path.name}, restore the original") from error
    return result


def _filename(revision):
    return f"{revision.version:04d}_{revision.name}.json"


def append(folder, previous, name, schema, renames):
    """Publish a complete revision without overwriting a concurrent writer."""
    data = dict(format=1, version=len(previous) + 1, name=name or "models", schema=schema,
                parent=previous[-1].checksum if previous else "", renames=renames)
    revision = _revision(data, previous)
    plan(previous[-1].schema if previous else {}, schema, renames)
    encoded = (json.dumps(data | {"checksum": revision.checksum}, sort_keys=True, indent=2) + "\n").encode()
    total = sum(path.stat().st_size for path in folder.glob("*.json"))
    if len(encoded) > _LIMIT or len(previous) >= 1000 or total + len(encoded) > 16 * _LIMIT:
        raise CliError("migration limit exceeded, consolidate the project history")
    folder.mkdir(exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=folder, delete_on_close=False) as tmp:
        tmp.write(encoded)
        tmp.close()
        os.link(tmp.name, folder / _filename(revision))
    return revision
