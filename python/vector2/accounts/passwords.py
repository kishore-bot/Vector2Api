"""Password hashing with scrypt from the standard library.

A stored hash names its own parameters, so the cost can rise later without
breaking old hashes. Argon2id needs an extra package, so it is not the default.
"""

import base64
import binascii
import functools
import hashlib
import hmac
import secrets
import unicodedata

from vector2.core.errors import Invalid

MIN_CHARS = 12
MAX_BYTES = 1024
DEFAULT_N, DEFAULT_R, DEFAULT_P = 2**15, 8, 1
_MAX_N = 2**17
_SALT_BYTES = 16
_KEY_BYTES = 32
_PREFIX = "scrypt"


def check_policy(password: object) -> None:
    """Raises `Invalid` for a password that is not allowed. The text is not kept anywhere."""
    if not isinstance(password, str):
        raise Invalid("password must be text")
    if len(password.encode("utf-8")) > MAX_BYTES:
        raise Invalid(f"password is longer than {MAX_BYTES} bytes")
    if len(unicodedata.normalize("NFKC", password)) < MIN_CHARS:
        raise Invalid(f"password needs at least {MIN_CHARS} characters")


def _derive(password: str, salt: bytes, n: int, r: int, p: int) -> bytes:
    text = unicodedata.normalize("NFKC", password).encode("utf-8")
    return hashlib.scrypt(text, salt=salt, n=n, r=r, p=p, dklen=_KEY_BYTES, maxmem=64 * 1024 * 1024)


def _b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def hash_password(password: str, *, n: int = DEFAULT_N, r: int = DEFAULT_R, p: int = DEFAULT_P) -> str:
    """The stored form: `scrypt$n$r$p$salt$key`. Raises `Invalid` when the policy fails."""
    check_policy(password)
    salt = secrets.token_bytes(_SALT_BYTES)
    return f"{_PREFIX}${n}${r}${p}${_b64(salt)}${_b64(_derive(password, salt, n, r, p))}"


def verify_password(password: object, stored: str) -> bool:
    """True when `password` matches `stored`. A malformed or too expensive hash is False."""
    if not isinstance(password, str) or len(password.encode("utf-8")) > MAX_BYTES:
        return False
    parts = stored.split("$") if isinstance(stored, str) else []
    if len(parts) != 6 or parts[0] != _PREFIX:
        return False
    try:
        n, r, p = int(parts[1]), int(parts[2]), int(parts[3])
        salt = base64.b64decode(parts[4], validate=True)
        expected = base64.b64decode(parts[5], validate=True)
    except (ValueError, binascii.Error):
        return False
    if not (1 < n <= _MAX_N and n & (n - 1) == 0 and 1 <= r <= 32 and 1 <= p <= 4):
        return False
    if len(expected) != _KEY_BYTES or len(salt) != _SALT_BYTES:
        return False
    try:
        computed = _derive(password, salt, n, r, p)
    except ValueError:
        return False  # the parameters need more memory than the limit: never a match
    return hmac.compare_digest(computed, expected)


@functools.cache
def dummy_hash() -> str:
    """A hash of a random password. Login checks against it for an unknown
    account, so the answer takes as long as for a known one."""
    return hash_password(secrets.token_urlsafe(24))
