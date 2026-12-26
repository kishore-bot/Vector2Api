"""x402 wire format, facilitator client and term checks (optional add-on `payments`).

Checked on 2026-12-22 against https://github.com/x402-foundation/x402, file
specs/x402-specification-v2.md (spec "Protocol Version 2") and specs/transports-v1/http.md:

- 402 body `PaymentRequired`: `x402Version`, `error`, `resource` {`url`}, `accepts` (a list of
  `PaymentRequirements`), `extensions`. Also sent base64 in the `PAYMENT-REQUIRED` header.
- `PaymentRequirements`: `scheme`, `network`, `amount` (atomic units as a string), `asset`,
  `payTo`, `maxTimeoutSeconds`, `extra`.
- Client header `PAYMENT-SIGNATURE`: base64 JSON `PaymentPayload` {`x402Version`, `resource`,
  `accepted` (the chosen requirements), `payload` (scheme specific), `extensions`}.
- Facilitator `POST {url}/verify` and `POST {url}/settle`, body {`x402Version`,
  `paymentPayload`, `paymentRequirements`}. Verify answers {`isValid`, `invalidReason`, `payer`};
  settle answers {`success`, `errorReason`, `payer`, `transaction`, `network`}.
- Settlement header: the spec says the details go in "the payment response field" and does not
  name it in the text read. We use `PAYMENT-RESPONSE` (unverified). The v1 names `X-PAYMENT`,
  `X-PAYMENT-RESPONSE` and `maxAmountRequired` are NOT supported.
"""

import asyncio
import base64
import binascii
import hashlib
import ipaddress
import json
import urllib.error
import urllib.request
from typing import Any
from urllib.parse import urlsplit

from vector2.core.errors import Unavailable

VERSION = 2
REQUIRED_HEADER = "PAYMENT-REQUIRED"
PAYMENT_HEADER = "PAYMENT-SIGNATURE"
RESPONSE_HEADER = "PAYMENT-RESPONSE"  # unverified name, see the module docstring
MAX_HEADER = 16 * 1024
MAX_FACILITATOR_ANSWER = 64 * 1024
TERMS = ("scheme", "network", "asset", "payTo", "amount", "maxTimeoutSeconds")


class Refused(Exception):
    """A payment that must not be served. `code` is stable and safe to show a client."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code
        self.message = message


def encode(value: Any) -> str:
    """Base64 of the JSON text, the form all x402 headers use."""
    text = json.dumps(value, separators=(",", ":"), sort_keys=True, allow_nan=False)
    return base64.b64encode(text.encode("utf-8")).decode("ascii")


def decode(text: str) -> dict:
    """The JSON object in a payment header. Anything else is refused."""
    if not isinstance(text, str) or not text or len(text) > MAX_HEADER:
        raise Refused("E_PAYMENT_INVALID", "The payment header is missing or too large.")
    try:
        value = json.loads(base64.b64decode(text, validate=True).decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        raise Refused("E_PAYMENT_INVALID", "The payment header is not base64 JSON.") from None
    if type(value) is not dict:
        raise Refused("E_PAYMENT_INVALID", "The payment must be a JSON object.")
    return value


def requirements(*, network: str, asset: str, pay_to: str, amount: int, timeout: int) -> dict:
    """The `PaymentRequirements` for one call. `amount` is an integer in atomic units."""
    return {
        "scheme": "exact",
        "network": network,
        "amount": str(amount),
        "asset": asset,
        "payTo": pay_to,
        "maxTimeoutSeconds": timeout,
    }


def required_body(terms: dict, url: str, error: str) -> dict:
    """The `PaymentRequired` body that a 402 answer carries."""
    return {
        "x402Version": VERSION,
        "error": error,
        "resource": {"url": url},
        "accepts": [terms],
    }


def same_terms(accepted: object, expected: dict) -> bool:
    """The payer must have chosen exactly the terms we asked for. Amounts are compared as text."""
    if type(accepted) is not dict:
        return False
    return all(str(accepted.get(key)) == str(expected[key]) for key in TERMS)


def replay_basis(payload: dict) -> str:
    """What identifies one payment. The EVM `exact` payload carries a nonce that is used once;
    two signatures over the same nonce are the same payment. A hex nonce is compared without
    case. A signed `transaction` (other networks) counts by the bytes signed. A payload with both
    has two possible ids, and one with neither has only its own text, which the payer can
    change at will: both are refused."""
    inner = payload.get("payload")
    auth = inner.get("authorization") if type(inner) is dict else None
    nonce = auth.get("nonce") if type(auth) is dict else None
    transaction = inner.get("transaction") if type(inner) is dict else None
    accepted = payload.get("accepted") if type(payload.get("accepted")) is dict else {}
    has_nonce = isinstance(nonce, str) and bool(nonce)
    has_transaction = isinstance(transaction, str) and bool(transaction)
    if has_nonce and has_transaction:
        raise Refused("E_PAYMENT_INVALID", "The payment has both a nonce and a transaction.")
    if has_nonce:
        return f"{accepted.get('network')}|{accepted.get('asset')}|nonce|{nonce.lower()}"
    if has_transaction:
        network = accepted.get("network")
        return f"{network}|transaction|{_transaction_id(network, transaction)}"
    raise Refused("E_PAYMENT_INVALID", "The payment needs an authorization nonce or a signed transaction.")


def _transaction_id(network: Any, transaction: str) -> str:
    """The bytes the payer signed, so other spellings of one payment get one id. Base64 is
    decoded first, as the facilitator does. A Solana transaction (`solana:` networks) leaves
    the fee payer's signature slot for the facilitator to fill, so its signatures are left out
    and only the message counts."""
    try:
        raw = base64.b64decode(transaction, validate=True)
    except (binascii.Error, ValueError):
        raise Refused("E_PAYMENT_INVALID", "The payment transaction is not base64.") from None
    if isinstance(network, str) and network.startswith("solana:"):
        raw = _solana_message(raw)
    return hashlib.sha256(raw).hexdigest()


def _solana_message(raw: bytes) -> bytes:
    # Wire format: compact-u16 signature count, 64 bytes per signature, then the message.
    count, shift, at = 0, 0, 0
    while True:
        if at >= len(raw) or at >= 3:
            raise Refused("E_PAYMENT_INVALID", "The payment transaction is cut short.")
        byte = raw[at]
        count |= (byte & 0x7F) << shift
        at += 1
        if not byte & 0x80:
            break
        shift += 7
    start = at + 64 * count
    if count == 0 or start >= len(raw):
        raise Refused("E_PAYMENT_INVALID", "The payment transaction is cut short.")
    return raw[start:]


def _safe_url(url: str) -> bool:
    """https, or plain http to this computer."""
    parts = urlsplit(url)
    if parts.scheme == "https":
        return bool(parts.hostname)
    if parts.scheme != "http" or not parts.hostname:
        return False
    if parts.hostname == "localhost":
        return True
    try:
        return ipaddress.ip_address(parts.hostname).is_loopback
    except ValueError:
        return False


class _SafeRedirects(urllib.request.HTTPRedirectHandler):
    """A redirect follows the rule of the facilitator URL."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not _safe_url(newurl):
            fp.close()
            raise urllib.error.HTTPError(req.full_url, code, "redirect to plain http", headers, None)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


class Facilitator:
    """Calls `/verify` and `/settle`. Every failure is `Unavailable`, so the caller fails closed."""

    def __init__(self, url: str, *, timeout: float = 5.0):
        if not _safe_url(url):
            raise ValueError("Give the facilitator as an https URL. Plain http is only for this computer")
        self._url = url.rstrip("/")
        self._timeout = timeout
        # Plain http stays on this computer, so it never goes through a proxy of the environment.
        local = (urllib.request.ProxyHandler({}),) if urlsplit(url).scheme == "http" else ()
        self._opener = urllib.request.build_opener(_SafeRedirects(), *local)

    async def verify(self, body: dict) -> dict:
        return await self._post("verify", body)

    async def settle(self, body: dict) -> dict:
        return await self._post("settle", body)

    async def _post(self, action: str, body: dict) -> dict:
        data = json.dumps(body, separators=(",", ":"), allow_nan=False).encode("utf-8")
        try:
            return await asyncio.wait_for(asyncio.to_thread(self._send, action, data), self._timeout + 1)
        except Unavailable:
            raise
        except (TimeoutError, asyncio.TimeoutError, OSError, ValueError) as error:
            raise Unavailable("The payment service did not answer. Try again later.") from error

    def _send(self, action: str, data: bytes) -> dict:
        request = urllib.request.Request(
            f"{self._url}/{action}", data=data, method="POST",
            headers={"Content-Type": "application/json", "Accept": "application/json"},
        )
        try:
            with self._opener.open(request, timeout=self._timeout) as answer:
                raw = answer.read(MAX_FACILITATOR_ANSWER + 1)
        except urllib.error.HTTPError as error:
            error.close()
            raise Unavailable("The payment service refused the request.") from error
        if len(raw) > MAX_FACILITATOR_ANSWER:
            raise ValueError("answer too large")
        value = json.loads(raw.decode("utf-8"))
        if type(value) is not dict:
            raise ValueError("answer is not an object")
        return value
