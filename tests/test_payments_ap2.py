"""AP2 payment mandates (ES256 compact JWS, profile in python/vector2/payments/ap2.py).

Keys are generated per test run. The mandate binds one checkout: operation, amount, asset,
network and payee. A valid mandate for another checkout, an expired one, or one with a bad
signature is refused. Nothing here touches a network or a real account.
"""

import base64
import json
import time

import pytest

pytest.importorskip("cryptography", reason="the payments extra is not installed")

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

from vector2.payments import verify_mandate
from vector2.payments.ap2 import checkout_hash
from vector2.payments.x402 import Refused

CHECKOUT = {"operation": "paid.answer", "amount": "10000", "asset": "0x00000000000000000000000000000000000000aa",
            "network": "test-net", "payTo": "0x00000000000000000000000000000000000000bb"}


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


@pytest.fixture(scope="module")
def keys():
    private = ec.generate_private_key(ec.SECP256R1())
    pem = private.public_key().public_bytes(serialization.Encoding.PEM,
                                            serialization.PublicFormat.SubjectPublicKeyInfo)
    other = ec.generate_private_key(ec.SECP256R1()).public_key().public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo)
    return private, pem, other


def mandate(private, *, checkout=CHECKOUT, exp=None, vct="mandate.payment.1", tamper=False):
    header = b64(json.dumps({"alg": "ES256", "typ": "JWT"}).encode())
    claims = {"vct": vct, "exp": exp if exp is not None else int(time.time()) + 300,
              "checkout_hash": checkout_hash(checkout)}
    body = b64(json.dumps(claims).encode())
    der = private.sign(f"{header}.{body}".encode(), ec.ECDSA(hashes.SHA256()))
    r, s = decode_dss_signature(der)
    signature = b64(r.to_bytes(32, "big") + s.to_bytes(32, "big"))
    if tamper:
        body = b64(json.dumps({**claims, "exp": claims["exp"] + 9999}).encode())
    return f"{header}.{body}.{signature}"


def test_valid_mandate_for_this_checkout_is_accepted(keys):
    private, pem, _ = keys
    claims = verify_mandate(mandate(private), public_key_pem=pem, checkout=CHECKOUT, now=int(time.time()))
    assert claims["vct"] == "mandate.payment.1"


def test_bad_signature_is_refused(keys):
    private, pem, _ = keys
    with pytest.raises(Refused, match="signature is not valid"):
        verify_mandate(mandate(private, tamper=True), public_key_pem=pem, checkout=CHECKOUT, now=int(time.time()))


def test_mandate_signed_by_another_key_is_refused(keys):
    private, _, other = keys
    with pytest.raises(Refused, match="signature is not valid"):
        verify_mandate(mandate(private), public_key_pem=other, checkout=CHECKOUT, now=int(time.time()))


def test_expired_mandate_is_refused(keys):
    private, pem, _ = keys
    token = mandate(private, exp=int(time.time()) - 1)
    with pytest.raises(Refused, match="expired"):
        verify_mandate(token, public_key_pem=pem, checkout=CHECKOUT, now=int(time.time()))


def test_mismatched_cart_or_price_is_refused(keys):
    private, pem, _ = keys
    token = mandate(private)
    for change in ({"amount": "10001"}, {"operation": "paid.other"}, {"payTo": "0x00000000000000000000000000000000000000ff"}):
        with pytest.raises(Refused, match="another checkout"):
            verify_mandate(token, public_key_pem=pem, checkout={**CHECKOUT, **change}, now=int(time.time()))


def test_wrong_mandate_type_is_refused(keys):
    private, pem, _ = keys
    with pytest.raises(Refused, match="not a payment mandate"):
        verify_mandate(mandate(private, vct="mandate.checkout.1"), public_key_pem=pem, checkout=CHECKOUT,
                       now=int(time.time()))


def test_malformed_token_is_refused(keys):
    _, pem, _ = keys
    for token in ("", "a.b", "a.b.c", "x" * 10000):
        with pytest.raises(Refused):
            verify_mandate(token, public_key_pem=pem, checkout=CHECKOUT, now=int(time.time()))
