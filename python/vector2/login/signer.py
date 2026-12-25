"""Makes the access tokens: JWTs signed with ES256, which the engine verifies."""

import base64
import binascii
import hashlib
import json
import logging

from vector2 import _native
from vector2.core.errors import StartupError
from vector2.login.settings import LoginKeys

log = logging.getLogger("vector2.login")
ISSUER = "vector2-login"


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _json(value: object) -> str:
    return _b64(json.dumps(value, separators=(",", ":")).encode("utf-8"))


def _load(text: str, name: str) -> _native.SigningKey:
    try:
        return _native.SigningKey(base64.b64decode(text.strip(), validate=True))
    except (ValueError, binascii.Error):
        raise StartupError(f"the secret {name} is not a signing key. Make one with "
                           "`python -m vector2.login.new_key`") from None


def _public(key: _native.SigningKey) -> dict:
    """The public key as a JWK. Its name is a hash of the key."""
    point = key.public()
    return {"kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig",
            "kid": hashlib.sha256(point).hexdigest()[:16], "x": _b64(point[1:33]), "y": _b64(point[33:])}


class Signer:
    def __init__(self, keys: LoginKeys, flavor: str, app: str):
        if keys.key is None:
            if flavor != "dev":
                raise StartupError("the login needs a signing key: `vector secrets set login.key` "
                                   f"--flavor {flavor}. Make one with `python -m vector2.login.new_key`")
            log.warning("no login.key is set, so this run signs with a key of its own. "
                        "Its tokens stop working when the app stops")
            self._key = _native.SigningKey(_native.SigningKey.generate())
        else:
            self._key = _load(keys.key.reveal(), "login.key")
        self._app = app
        current = _public(self._key)
        self._header = _json({"alg": "ES256", "typ": "at+jwt", "kid": current["kid"]})
        previous = [] if keys.previous is None else [_public(_load(keys.previous.reveal(), "login.previous"))]
        self._published = [current, *previous]

    def token(self, *, user: str, tenant: str, permissions: list[str], now: int, seconds: int) -> str:
        claims = {"iss": ISSUER, "aud": self._app, "sub": user, "tenant": tenant, "iat": now,
                  "exp": now + seconds, "permissions": permissions}
        signed = f"{self._header}.{_json(claims)}"
        return f"{signed}.{_b64(self._key.sign(signed.encode('ascii')))}"

    def verifier(self) -> _native.Oidc:
        """The engine's verifier for these tokens. The keys never go stale: they are ours."""
        verifier = _native.Oidc(ISSUER, self._app, ["ES256"], 0, 2**40, "tenant", "sub")
        verifier.replace(json.dumps({"keys": self._published}).encode("utf-8"))
        return verifier
