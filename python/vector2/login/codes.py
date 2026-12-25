"""TOTP codes as in RFC 6238: SHA-1, 6 digits, a new one every 30 seconds, which is what
authenticator apps expect."""

import base64
import hashlib
import hmac
from urllib.parse import quote

PERIOD = 30
DIGITS = 6
# One step before and after, for a clock that is a little wrong.
_DRIFT = 1


def code_at(secret: bytes, step: int) -> str:
    mac = hmac.new(secret, step.to_bytes(8, "big"), hashlib.sha1).digest()
    at = mac[-1] & 0x0F
    number = int.from_bytes(mac[at:at + 4], "big") & 0x7FFFFFFF
    return f"{number % 10**DIGITS:0{DIGITS}d}"


def matching_step(secret: bytes, code: str, now: float, after: int) -> int | None:
    """The time step of this code, if it is newer than `after`, the last one used."""
    if len(code) != DIGITS or not code.isascii() or not code.isdigit():
        return None
    current = int(now // PERIOD)
    found = None
    for step in range(current - _DRIFT, current + _DRIFT + 1):
        if hmac.compare_digest(code_at(secret, step), code) and step > after:
            found = step
    return found


def base32(secret: bytes) -> str:
    return base64.b32encode(secret).decode("ascii").rstrip("=")


def uri(secret: bytes, app: str, username: str) -> str:
    """For the QR code that an authenticator app reads."""
    return f"otpauth://totp/{quote(app)}:{quote(username)}?secret={base32(secret)}&issuer={quote(app)}"
