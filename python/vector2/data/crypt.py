"""`Encrypted()` fields: AES-256-GCM, bound to the table, field, tenant and row.

    class Card(Model, tenant=True):
        id: UUID = key()
        tenant_id: str
        number: Annotated[str, Encrypted()]

The key is `[database] encryption_key`, 32 random bytes in base64, from the
vault (`vector secrets set database.encryption_key`). To change it, move the
old one to `old_encryption_keys` (commas between several). Old values still
open; a row is sealed with the new key when the field is written again.

A value copied to another row, field, table or tenant does not open.
"""

import base64
import binascii
import dataclasses
import json
from typing import Any

from vector2 import _native
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import DatabaseError, StartupError
from vector2.data.model import Meta
from vector2.data.port.rules import check_value

# Marks the form of a stored value, so that it can change later.
_FORM = "v1:"


class Keys:
    """The key that seals, and the older ones that only open."""

    def __init__(self, current: bytes, old: tuple[bytes, ...] = ()):
        self._keys = (current, *old)

    def seal(self, text: str, context: str) -> str:
        return _FORM + base64.b64encode(_native.seal(self._keys[0], text, context)).decode("ascii")

    def open(self, stored: str, context: str) -> str:
        try:
            if stored.startswith(_FORM):
                sealed = base64.b64decode(stored[len(_FORM):], validate=True)
                for key in self._keys:
                    try:
                        return _native.unseal(key, sealed, context)
                    except ValueError:
                        continue
        except binascii.Error:
            pass
        # Nothing of the value or the keys is said.
        raise DatabaseError("an encrypted value does not open: another key, or it was moved or changed")


def keys_of(settings: DatabaseSettings) -> Keys | None:
    """The keys of `[database]`, or None when there is no key."""
    if settings.encryption_key is None:
        if settings.old_encryption_keys is not None:
            raise StartupError("[database] has old_encryption_keys but no encryption_key")
        return None
    old = settings.old_encryption_keys
    others = old.reveal().split(",") if old is not None else []
    return Keys(_key(settings.encryption_key.reveal()), tuple(map(_key, others)))


def _key(text: str) -> bytes:
    try:
        key = base64.b64decode(text.strip(), validate=True)
    except binascii.Error, ValueError:
        key = b""
    if len(key) != 32:
        raise StartupError(
            "an encryption key of [database] is 32 random bytes in base64: "
            'python -c "import base64,os; print(base64.b64encode(os.urandom(32)).decode())"'
        )
    return key


def _context(meta: Meta, name: str, tenant: str | None, key: object) -> str:
    """What a value belongs to. As JSON, so that no two can look alike."""
    return json.dumps([meta.table, name, tenant, str(key)])


def _need(keys: Keys | None, meta: Meta) -> Keys:
    if keys is None:
        raise StartupError(
            f"{meta.cls.__name__} has Encrypted() fields: set database.encryption_key in the vault"
        )
    return keys


def seal_values(
    keys: Keys | None, meta: Meta, values: dict[str, Any], tenant: str | None, key: object,
) -> dict[str, Any]:
    """The values of a row as they are stored. The limits of a field are checked here,
    because the database only sees the sealed text."""
    keys = _need(keys, meta)
    if meta.tenant_name and tenant is None:
        raise DatabaseError(f"{meta.cls.__name__}: say which tenant the row belongs to")
    sealed = dict(values)
    for name in meta.encrypted:
        if (value := values.get(name)) is not None:
            column = meta.columns[name]
            if column.limits:
                check_value(column, value)
            sealed[name] = keys.seal(value, _context(meta, name, tenant, key))
    return sealed


def open_row(keys: Keys | None, meta: Meta, row: Any) -> Any:
    """The row with its encrypted fields opened."""
    keys = _need(keys, meta)
    tenant = getattr(row, meta.tenant_name) if meta.tenant_name else None
    key = getattr(row, meta.key.name)
    opened = {
        name: keys.open(stored, _context(meta, name, tenant, key))
        for name in meta.encrypted
        if (stored := getattr(row, name)) is not None
    }
    return dataclasses.replace(row, **opened)
