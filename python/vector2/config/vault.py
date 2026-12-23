"""Encrypted secrets.

`secrets.toml` holds the names in the open and the values encrypted, so it
belongs into Git. Each flavor has its own key in `.vector/keys/`, which does
not. A server gets its key as a file too, named by VECTOR_KEY_FILE.
"""

import base64
import binascii
import hashlib
import os
import re
import tomllib
from pathlib import Path

from vector2 import _native
from vector2.core.errors import StartupError
from vector2.config.private import private_folder, write_private

FILE = "secrets.toml"
KEY_FILE_VARIABLE = "VECTOR_KEY_FILE"
# `v1:` has no key name (older files). `v2:<key id>:` names the key that sealed it.
_VERSION = "v1:"
_VERSION_KEYED = "v2:"
# Old keys kept for reading after `rotate`, until `retire` removes them.
_RETIRED_LIMIT = 8
_HEAD = "# Made by `vector secrets`. The values are encrypted, so this file belongs into Git.\n"


class Vault:
    def __init__(self, folder: Path, flavor: str):
        self.path = folder / FILE
        self.flavor = flavor
        self._folder = folder
        self._all = self._load()
        self._mine = self._all.get(flavor, {})

    def names(self) -> list[str]:
        return sorted(self._mine)

    def flavors(self) -> list[str]:
        return [flavor for flavor, values in self._all.items() if values]

    def get(self, name: str) -> str:
        """The value. `name` must be one of `names()`."""
        return self.open_value(name, self._mine[name])

    def seal_value(self, name: str, value: str) -> str:
        """Seals `value` for a row in a database, under `name`. The text is bound to the
        name and the flavor, so a copy moved to another row does not open. The key stays
        in the key file, so the database holds no key."""
        if not value:
            raise StartupError("the value is empty. Nothing was sealed")
        return self._seal(self._key(), name, value)

    def open_value(self, name: str, sealed: str) -> str:
        """The value that `seal_value` made for `name`. Raises StartupError when it does not open."""
        try:
            wanted, data = _unpack(sealed)
            keys = self._keys_for(wanted)
        except (ValueError, binascii.Error) as error:
            raise StartupError(f"cannot open {name} for {self.flavor}: {error}") from error
        error: Exception = ValueError("no key opens it")
        for key in keys:
            try:
                return _native.unseal(key, data, self._context(name))
            except ValueError as found:
                error = found
        raise StartupError(f"cannot open {name} for {self.flavor}: {error}") from error

    def key_file(self) -> Path:
        """Where the current key of this flavor is kept."""
        return self._key_path()

    def retired_path(self) -> Path:
        """Old keys, kept for reading until `retire`. Next to the current key."""
        return self._key_path().with_suffix(".retired")

    def retired_keys(self) -> list[bytes]:
        """The old keys that still open values."""
        path = self.retired_path()
        try:
            lines = path.read_text().splitlines()
        except FileNotFoundError:
            return []
        except OSError as error:
            raise StartupError(f"cannot read {path}: {error.strerror}") from error
        try:
            return [_decode_key(line) for line in lines if line.strip()]
        except ValueError as error:
            raise StartupError(f"{path} is damaged: {error}") from error

    def rotate(self) -> tuple[Path, int]:
        """A new key encrypts every value. The old key stays for reading until
        `retire`. Returns the new key file and how many values were sealed again.

        The order keeps every value readable if this stops half-way: the old key
        is kept first, then the new key is written, then the values are saved.
        """
        values = {name: self.get(name) for name in self._mine}
        old = self._key()
        kept = [old, *self.retired_keys()]
        unique: list[bytes] = []
        seen: set[str] = set()
        for found in kept:
            if (found_id := key_id(found)) not in seen:
                seen.add(found_id)
                unique.append(found)
        if len(unique) > _RETIRED_LIMIT:
            raise StartupError(
                f"{len(unique)} old keys would be kept for {self.flavor}. The limit is {_RETIRED_LIMIT}. "
                "Run `vector secrets retire` first. Nothing was changed"
            )
        key = bytes(_native.new_key())
        sealed = {name: self._seal(key, name, value) for name, value in values.items()}
        path = self._key_path()
        try:
            if KEY_FILE_VARIABLE not in os.environ:
                private_folder(self._folder, "keys")
            write_private(self.retired_path(), "".join(_encode_key(k) for k in unique))
        except OSError as error:
            raise StartupError(f"cannot write {self.retired_path()}: {error.strerror}") from error
        self._write_key(key)
        self._mine = sealed
        self._save()
        return path, len(sealed)

    def retire(self) -> int:
        """Removes the old keys, once every value is sealed with the current key.
        Returns how many old keys were removed."""
        current = key_id(self._key())
        for name, sealed in self._mine.items():
            wanted, _ = _unpack(sealed)
            if wanted != current:
                raise StartupError(
                    f"{name} is still sealed with an older key. Run `vector secrets rotate` first. "
                    "Nothing was changed"
                )
            self.get(name)  # it must open now, before the old key goes
        removed = len(self.retired_keys())
        self.retired_path().unlink(missing_ok=True)
        return removed

    def _keys_for(self, wanted: str | None) -> list[bytes]:
        """The current key and the old ones. The one named by the value comes first."""
        current = self._key()
        pairs = [(key_id(current), current), *((key_id(k), k) for k in self.retired_keys())]
        pairs.sort(key=lambda pair: pair[0] != wanted)
        return [key for _, key in pairs]

    def set(self, name: str, value: str) -> None:
        if not re.fullmatch(r"[A-Za-z_]\w*\.[A-Za-z_]\w*", name, re.ASCII):
            raise StartupError(f"write {name!r} as section.field, for example: shop.api_key")
        if not value:
            raise StartupError("the value is empty. Nothing was changed")
        self._mine[name] = self._seal(self._key(), name, value)
        self._save()

    def remove(self, name: str) -> None:
        if name not in self._mine:
            raise StartupError(f"there is no {name} for {self.flavor}")
        del self._mine[name]
        self._save()

    def init(self) -> Path:
        """Makes the key of this flavor."""
        path = self._key_path()
        if path.exists():
            raise StartupError(f"{path} exists already. Nothing was changed")
        if self._mine:
            raise StartupError(
                f"{FILE} has secrets for {self.flavor}, and a new key cannot open them. Copy the "
                f"key from a colleague or the server to {path}"
            )
        return self._write_key(_native.new_key())

    def rekey(self) -> Path:
        """Encrypts everything again with a new key."""
        values = {name: self.get(name) for name in self._mine}
        path, old = self._key_path(), self._key()
        key = _native.new_key()
        self._mine.update((name, self._seal(key, name, v)) for name, v in values.items())
        # When this stops half-way, the old key is still there under its other name.
        backup = path.with_suffix(".old")
        write_private(backup, _encode_key(old))
        self._write_key(key)
        self._save()
        backup.unlink()
        return path

    def _context(self, name: str) -> str:
        return f"{self.flavor}/{name}"

    def _seal(self, key: bytes, name: str, value: str) -> str:
        data = _native.seal(key, value, self._context(name))
        return f"{_VERSION_KEYED}{key_id(key)}:" + base64.b64encode(bytes(data)).decode()

    def _key_path(self) -> Path:
        if given := os.environ.get(KEY_FILE_VARIABLE):
            return Path(given)
        return self._folder / ".vector" / "keys" / f"{self.flavor}.key"

    def _key(self) -> bytes:
        path = self._key_path()
        try:
            return _decode_key(path.read_text())
        except FileNotFoundError as error:
            raise StartupError(
                f"the key for {self.flavor} is missing: {path}. Make one with "
                f"`vector secrets init --flavor {self.flavor}`, or copy the one that your team uses"
            ) from error
        except OSError as error:
            raise StartupError(f"cannot read {path}: {error.strerror}") from error
        except ValueError as error:
            raise StartupError(f"{path} is not a key of Vector2API") from error

    def _write_key(self, key: bytes) -> Path:
        path = self._key_path()
        try:
            if KEY_FILE_VARIABLE not in os.environ:
                private_folder(self._folder, "keys")
            write_private(path, _encode_key(key))
        except OSError as error:
            raise StartupError(f"cannot write {path}: {error.strerror}") from error
        return path

    def _load(self) -> dict[str, dict[str, str]]:
        try:
            with self.path.open("rb") as file:
                found = tomllib.load(file)
        except FileNotFoundError:
            return {}
        except OSError as error:
            raise StartupError(f"cannot read {self.path}: {error.strerror}") from error
        except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
            raise StartupError(f"{self.path}: {error}") from error
        for flavor, values in found.items():
            if not isinstance(values, dict) or not all(isinstance(v, str) for v in values.values()):
                raise StartupError(f"{self.path}: {flavor} is damaged. Use `vector secrets` to change it")
        return found

    def _save(self) -> None:
        self._all[self.flavor] = self._mine
        lines = [_HEAD]
        for flavor in sorted(self._all):
            if values := self._all[flavor]:
                lines.append(f"\n[{flavor}]\n")
                lines += [f'"{name}" = "{values[name]}"\n' for name in sorted(values)]
        # Others see the old file or the new one, never half of it. The new file is made
        # fresh (O_EXCL), so a link planted next to the vault is never followed. Its values
        # are sealed, so it keeps the usual 0644 mode for a service user with VECTOR_KEY_FILE.
        new = self.path.with_name(f".{FILE}.{os.getpid()}.tmp")
        try:
            new.unlink(missing_ok=True)
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
            with os.fdopen(os.open(new, flags, 0o644), "w", encoding="utf-8") as stream:
                stream.write("".join(lines))
            os.replace(new, self.path)
        except OSError as error:
            new.unlink(missing_ok=True)
            raise StartupError(f"cannot write {self.path}: {error.strerror}") from error


_KEY_HEAD = "vector-key-1:"


def key_id(key: bytes) -> str:
    """A short name for a key, written next to the values it sealed. It is a
    hash, so it shows nothing of the key."""
    return hashlib.sha256(bytes(key)).hexdigest()[:16]


def _unpack(sealed: str) -> tuple[str | None, bytes]:
    """The key id (None for `v1:`) and the sealed bytes of one stored value."""
    if sealed.startswith(_VERSION_KEYED):
        _, wanted, body = sealed.split(":", 2)
        return wanted, base64.b64decode(body, validate=True)
    if sealed.startswith(_VERSION):
        return None, base64.b64decode(sealed.removeprefix(_VERSION), validate=True)
    raise ValueError("it is written in an unknown way")


def _encode_key(key: bytes) -> str:
    return f"{_KEY_HEAD}{base64.b64encode(bytes(key)).decode()}\n"


def _decode_key(text: str) -> bytes:
    text = text.strip()
    if not text.startswith(_KEY_HEAD):
        raise ValueError("no key")
    key = base64.b64decode(text.removeprefix(_KEY_HEAD), validate=True)
    if len(key) != 32:
        raise ValueError("wrong length")
    return key
