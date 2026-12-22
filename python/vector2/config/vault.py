"""Encrypted secrets.

`secrets.toml` holds the names in the open and the values encrypted, so it
belongs into Git. Each flavor has its own key in `.vector/keys/`, which does
not. A server gets its key as a file too, named by VECTOR_KEY_FILE.
"""

import base64
import binascii
import os
import re
import tomllib
from pathlib import Path

from vector2 import _native
from vector2.core.errors import StartupError
from vector2.config.private import private_folder, write_private

FILE = "secrets.toml"
KEY_FILE_VARIABLE = "VECTOR_KEY_FILE"
_VERSION = "v1:"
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
        sealed = self._mine[name]
        key = self._key()
        try:
            if not sealed.startswith(_VERSION):
                raise ValueError("it is written in an unknown way")
            data = base64.b64decode(sealed.removeprefix(_VERSION), validate=True)
            return _native.unseal(key, data, self._context(name))
        except (ValueError, binascii.Error) as error:
            raise StartupError(f"cannot open {name} for {self.flavor}: {error}") from error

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
        return _VERSION + base64.b64encode(bytes(data)).decode()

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
        # Others see the old file or the new one, never half of it.
        new = self.path.with_name(f".{FILE}.new")
        try:
            new.write_text("".join(lines), encoding="utf-8")
            os.replace(new, self.path)
        except OSError as error:
            raise StartupError(f"cannot write {self.path}: {error.strerror}") from error


_KEY_HEAD = "vector-key-1:"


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
