"""Signed cookie sessions and CSRF tokens.

A session is a JSON object with an expiry, signed with HMAC-SHA256. The cookie
holds the payload and the signature, so the server keeps no session table. A
second key, `previous`, verifies old cookies while the key is rotated.
The cookie always has `__Host-`, `Secure`, `HttpOnly` and `SameSite`, so it
needs HTTPS, which HTTP/3 already requires.
"""

import base64
import binascii
import hashlib
import hmac
import json
import secrets
import time
from collections.abc import Callable, Mapping

from vector2.core.errors import Invalid

COOKIE = "__Host-vector_session"
MAX_COOKIE_BYTES = 4096
MIN_KEY_BYTES = 32
MIN_AGE, MAX_AGE = 60, 30 * 86400


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _unb64(text: str) -> bytes:
    if not text or not text.isascii():
        raise ValueError("not base64url")
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


class Sessions:
    """Seals and opens session data. Build one per app with the key from the vault."""

    def __init__(self, key: bytes, *, previous: bytes | None = None, max_age: int = 86400,
                 same_site: str = "Lax", clock: Callable[[], float] = time.time):
        if len(key) < MIN_KEY_BYTES or (previous is not None and len(previous) < MIN_KEY_BYTES):
            raise Invalid(f"the session key needs at least {MIN_KEY_BYTES} bytes. Create a longer one")
        if not MIN_AGE <= max_age <= MAX_AGE:
            raise Invalid(f"session max_age must be from {MIN_AGE} to {MAX_AGE} seconds")
        if same_site not in ("Lax", "Strict"):
            raise Invalid('session same_site must be "Lax" or "Strict"')
        self._keys = [key] + ([previous] if previous is not None else [])
        self._max_age = max_age
        self._same_site = same_site
        self._clock = clock

    @classmethod
    def from_settings(cls, settings, *, clock: Callable[[], float] = time.time) -> "Sessions":
        """Build from a `SessionSettings` (see vector2.web.settings)."""
        previous = settings.previous_key.reveal().encode("utf-8") if settings.previous_key is not None else None
        return cls(settings.key.reveal().encode("utf-8"), previous=previous, max_age=settings.max_age,
                   same_site=settings.same_site, clock=clock)

    def _sign(self, key: bytes, payload: str) -> str:
        return _b64(hmac.new(key, b"session:" + payload.encode("ascii"), hashlib.sha256).digest())

    def seal(self, data: Mapping[str, object]) -> str:
        """The cookie value for `data`. Raises Invalid if it is too big."""
        body = {"d": dict(data), "exp": int(self._clock()) + self._max_age}
        payload = _b64(json.dumps(body, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("utf-8"))
        token = f"{payload}.{self._sign(self._keys[0], payload)}"
        if len(token) > MAX_COOKIE_BYTES:
            raise Invalid("the session is too big. Store less in it")
        return token

    def open(self, token: str | None) -> dict | None:
        """The session data, or None when the cookie is missing, forged, expired or
        malformed. The reason is not told, so an attacker learns nothing."""
        if not token or len(token) > MAX_COOKIE_BYTES or not token.isascii() or token.count(".") != 1:
            return None
        payload, _, signature = token.partition(".")
        if not any(hmac.compare_digest(signature, self._sign(key, payload)) for key in self._keys):
            return None
        try:
            body = json.loads(_unb64(payload))
        except (ValueError, binascii.Error, UnicodeDecodeError):
            return None
        if not isinstance(body, dict) or not isinstance(body.get("d"), dict):
            return None
        expires = body.get("exp")
        if not isinstance(expires, int) or isinstance(expires, bool) or expires <= self._clock():
            return None
        return body["d"]

    def set_cookie(self, token: str) -> str:
        """The Set-Cookie header value for `token`."""
        return (f"{COOKIE}={token}; Path=/; Max-Age={self._max_age}; "
                f"HttpOnly; Secure; SameSite={self._same_site}")

    def clear_cookie(self) -> str:
        return f"{COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite={self._same_site}"

    def csrf_token(self, session_id: str) -> str:
        """A token tied to one session. Send it with each unsafe request."""
        return _b64(hmac.new(self._keys[0], b"csrf:" + session_id.encode("utf-8"), hashlib.sha256).digest())

    def csrf_ok(self, session_id: str | None, given: str | None) -> bool:
        if not session_id or not given or not given.isascii():
            return False
        return hmac.compare_digest(self.csrf_token(session_id), given)


def new_session_id() -> str:
    """A random id stored in each new session. Used for CSRF tokens."""
    return secrets.token_urlsafe(24)


def read_cookie(header: str | None) -> str | None:
    """The session cookie from a Cookie header, or None."""
    if not header or len(header) > 8192:
        return None
    for part in header.split(";"):
        name, _, value = part.strip().partition("=")
        if name == COOKIE:
            return value
    return None
