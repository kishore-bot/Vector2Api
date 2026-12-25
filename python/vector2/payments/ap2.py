"""AP2 mandate check for the `payments` add-on.

Checked on 2026-12-22 against https://github.com/google-agentic-commerce/AP2, file
docs/ap2/specification.md (spec "v0.2"). The spec names a Checkout Mandate (`mandate.checkout.*`)
and a Payment Mandate (`mandate.payment.1`), both SD-JWT credentials. "Intent" and "Cart" are
v0.1 names. The spec does not define `iss`, `aud`, `nonce` or `iat`.

This module checks a narrower profile, not the full spec:
- the token is a compact JWS signed with ES256 (ECDSA P-256, SHA-256) by a key the owner gives;
- `vct` is `mandate.payment.1`, and `exp` is in the future;
- `checkout_hash` is the SHA-256 of the canonical JSON of the checkout this call asks for
  (operation, amount, asset, network, payTo), so a mandate for another cart or price is refused.
NOT implemented (unverified or out of scope): SD-JWT disclosures, key binding (`cnf`), receipts,
and the Checkout Mandate. The header name `AP2-MANDATE` is ours, not from the spec.
"""

import base64
import hashlib
import json
from typing import Any

from vector2.payments.x402 import Refused

VCT = "mandate.payment.1"
HEADER = "AP2-MANDATE"
MAX_TOKEN = 8 * 1024


def checkout_hash(checkout: dict) -> str:
    text = json.dumps(checkout, separators=(",", ":"), sort_keys=True, allow_nan=False)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def mandate_id(token: str) -> str:
    """What identifies one mandate: the SHA-256 of its signed part. The signature text is
    left out, because one signature can be written in several ways."""
    return hashlib.sha256(token.rpartition(".")[0].encode("ascii")).hexdigest()


def _b64(part: str) -> bytes:
    try:
        return base64.urlsafe_b64decode(part + "=" * (-len(part) % 4))
    except ValueError:
        raise Refused("E_MANDATE", "The mandate is not base64url.") from None


def _json(part: str) -> dict:
    try:
        value: Any = json.loads(_b64(part).decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        raise Refused("E_MANDATE", "The mandate is not JSON.") from None
    if type(value) is not dict:
        raise Refused("E_MANDATE", "The mandate must be a JSON object.")
    return value


def verify_mandate(token: str, *, public_key_pem: bytes, checkout: dict, now: int) -> dict:
    """The claims of a valid mandate for exactly this checkout. Raises `Refused` otherwise."""
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.hazmat.primitives.asymmetric.utils import encode_dss_signature

    if type(token) is not str or not token or len(token) > MAX_TOKEN:
        raise Refused("E_MANDATE", "The mandate is missing or too large.")
    parts = token.split(".")
    if len(parts) != 3:
        raise Refused("E_MANDATE", "The mandate must have three parts.")
    if _json(parts[0]).get("alg") != "ES256":
        raise Refused("E_MANDATE", "The mandate must be signed with ES256.")
    key = serialization.load_pem_public_key(public_key_pem)
    if not isinstance(key, ec.EllipticCurvePublicKey) or key.curve.name != "secp256r1":
        raise Refused("E_MANDATE", "The mandate key must be a P-256 public key.")
    signature = _b64(parts[2])
    if len(signature) != 64:
        raise Refused("E_MANDATE", "The mandate signature has the wrong size.")
    raw = encode_dss_signature(int.from_bytes(signature[:32], "big"), int.from_bytes(signature[32:], "big"))
    try:
        key.verify(raw, f"{parts[0]}.{parts[1]}".encode("ascii"), ec.ECDSA(hashes.SHA256()))
    except InvalidSignature:
        raise Refused("E_MANDATE", "The mandate signature is not valid.") from None
    claims = _json(parts[1])
    if claims.get("vct") != VCT:
        raise Refused("E_MANDATE", "The mandate is not a payment mandate.")
    expires = claims.get("exp")
    if type(expires) is not int or expires <= now:
        raise Refused("E_MANDATE", "The mandate has expired.")
    if claims.get("checkout_hash") != checkout_hash(checkout):
        raise Refused("E_MANDATE", "The mandate is for another checkout.")
    return claims
