"""The checks of WebAuthn (passkeys), for ES256 and Ed25519 keys with `none` attestation.
Everything that does not fit is a `ValueError`."""

import base64
import hashlib
import hmac
import json
from dataclasses import dataclass

from vector2 import _native
from vector2.login import cbor

ES256, EDDSA = -7, -8
_PRESENT, _VERIFIED, _WITH_KEY = 0x01, 0x04, 0x40
_MOST = 4096


@dataclass(frozen=True, slots=True)
class Site:
    rp_id: str
    origins: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class Credential:
    id: bytes
    algorithm: int
    public_key: bytes
    counter: int


def decode(text: str) -> bytes:
    """Base64url without padding, as browsers send it."""
    if not isinstance(text, str) or len(text) > _MOST * 2:
        raise ValueError("too long")
    return base64.b64decode(text + "=" * (-len(text) % 4), altchars=b"-_", validate=True)


def challenge_of(client_data: bytes) -> str:
    try:
        found = json.loads(client_data)
    except RecursionError:
        raise ValueError("too deep") from None
    if not isinstance(found, dict) or not isinstance(found.get("challenge"), str):
        raise ValueError("no challenge")
    return found["challenge"]


def _client(client_data: bytes, kind: str, challenge: str, site: Site) -> None:
    found = json.loads(client_data)
    if (not isinstance(found, dict) or found.get("type") != kind or found.get("origin") not in site.origins
            or found.get("crossOrigin") not in (None, False)
            or not hmac.compare_digest(str(found.get("challenge")).encode(), challenge.encode())):
        raise ValueError("the client data does not fit")


def _authenticator(data: bytes, site: Site) -> tuple[int, int]:
    """The flags and the sign counter, after the site and the user were checked."""
    if len(data) < 37 or data[:32] != hashlib.sha256(site.rp_id.encode("ascii")).digest():
        raise ValueError("another site")
    flags = data[32]
    # A passkey is the whole login, so the device must have checked who holds it.
    if flags & (_PRESENT | _VERIFIED) != _PRESENT | _VERIFIED:
        raise ValueError("the user was not checked")
    return flags, int.from_bytes(data[33:37], "big")


def _public_key(cose: object) -> tuple[int, bytes]:
    if not isinstance(cose, dict):
        raise ValueError("no key")
    kind, algorithm, curve, x, y = (cose.get(label) for label in (1, 3, -1, -2, -3))
    if not isinstance(x, bytes) or len(x) != 32:
        raise ValueError("bad key")
    if (kind, algorithm, curve) == (2, ES256, 1) and isinstance(y, bytes) and len(y) == 32:
        return ES256, b"\x04" + x + y
    if (kind, algorithm, curve) == (1, EDDSA, 6):
        return EDDSA, x
    raise ValueError("this kind of key is not supported")


def registration(client_data: bytes, attestation: bytes, challenge: str, site: Site) -> Credential:
    _client(client_data, "webauthn.create", challenge, site)
    found, end = cbor.decode(attestation)
    if (end != len(attestation) or not isinstance(found, dict) or found.get("fmt") != "none"
            or found.get("attStmt") != {} or not isinstance(data := found.get("authData"), bytes)):
        raise ValueError("only attestation none is supported")
    flags, counter = _authenticator(data, site)
    if not flags & _WITH_KEY or len(data) < 55:
        raise ValueError("no key")
    size = int.from_bytes(data[53:55], "big")
    if not 1 <= size <= 1023 or len(data) < 55 + size:
        raise ValueError("bad credential id")
    cose, _ = cbor.decode(data, 55 + size)
    algorithm, public_key = _public_key(cose)
    return Credential(data[55:55 + size], algorithm, public_key, counter)


def assertion(client_data: bytes, data: bytes, signature: bytes, challenge: str, site: Site,
              credential: Credential) -> int:
    """The new sign counter of a good login with this credential."""
    _client(client_data, "webauthn.get", challenge, site)
    _, counter = _authenticator(data, site)
    signed = data + hashlib.sha256(client_data).digest()
    if not _native.verify_signature(credential.algorithm, credential.public_key, signed, signature):
        raise ValueError("bad signature")
    # A counter that does not go up means a copied key. Many passkeys always send 0.
    if (counter or credential.counter) and counter <= credential.counter:
        raise ValueError("the sign counter went back")
    return counter
