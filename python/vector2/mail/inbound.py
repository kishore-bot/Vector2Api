"""Inbound mail through a configured gateway.

The gateway posts each raw message to your public route, with a signature.
`receive` checks the signature first and only then reads the message. It
publishes an `InboundMail` event, so it must run inside a unit handler.

    # In a public route: `await receive(raw_body, request_headers, settings=mail_settings)`
    # where the body is the raw bytes of the POST and the headers are its headers.

Generic signature: `X-Vector-Timestamp` (Unix seconds) and
`X-Vector-Signature: sha256=<hex>`, where the hex is HMAC-SHA256 of
`timestamp + "." + body` with `[mail].inbound_secret`. Another gateway passes
its own `verify(headers, body) -> bool` to `receive`.
"""

import email.policy
import hashlib
import hmac
import time
from collections.abc import Callable, Mapping
from email import message_from_bytes
from email.utils import getaddresses, parseaddr

from vector2.core.errors import Forbidden, Unavailable
from vector2.events.api import publish
from vector2.events.mail import InboundMail
from vector2.mail.errors import MailInvalid, MailTooLarge
from vector2.mail.settings import MailSettings

Verifier = Callable[[Mapping[str, str], bytes], bool]
SIGNATURE_HEADER = "x-vector-signature"
TIMESTAMP_HEADER = "x-vector-timestamp"
MAX_TEXT = 32 * 1024


def hmac_verifier(secret: bytes, *, tolerance: int, clock: Callable[[], float] = time.time) -> Verifier:
    """The generic check. A timestamp outside `tolerance` seconds is refused, which limits replays."""

    def verify(headers: Mapping[str, str], body: bytes) -> bool:
        values = {str(key).lower(): str(value) for key, value in headers.items()}
        stamp = values.get(TIMESTAMP_HEADER, "")
        given = values.get(SIGNATURE_HEADER, "")
        if not stamp.isdigit() or len(stamp) > 12 or not given.startswith("sha256="):
            return False
        if abs(clock() - int(stamp)) > tolerance:
            return False
        expected = hmac.new(secret, stamp.encode() + b"." + body, hashlib.sha256).hexdigest()
        return hmac.compare_digest(expected.encode(), given[len("sha256="):].encode("utf-8", "replace"))

    return verify


def default_verifier(settings: MailSettings) -> Verifier:
    if settings.inbound_secret is None:
        raise Unavailable("inbound mail is off. Set [mail].inbound_secret in vector.toml")
    return hmac_verifier(settings.inbound_secret.reveal().encode(), tolerance=settings.inbound_tolerance)


def parse(body: bytes, *, received: float) -> InboundMail:
    """Read a raw RFC 5322 message into the event. Malformed text raises `MailInvalid`."""
    message = message_from_bytes(body, policy=email.policy.default)
    part = message.get_body(preferencelist=("plain",))
    try:
        text = part.get_content() if part is not None else ""
    except (LookupError, ValueError, KeyError, UnicodeError):
        raise MailInvalid("inbound: the text part cannot be decoded") from None
    recipients = [address for _, address in getaddresses(
        [str(v) for v in (*message.get_all("To", []), *message.get_all("Cc", []))]) if address]
    return InboundMail(
        sender=parseaddr(str(message.get("From", "")))[1],
        recipients=recipients,
        subject=str(message.get("Subject", ""))[:998],
        text=str(text)[:MAX_TEXT],
        message_id=str(message.get("Message-ID", ""))[:998],
        received=received,
    )


async def receive(
    body: bytes, headers: Mapping[str, str], *, settings: MailSettings, verify: Verifier | None = None,
) -> str:
    """Check the gateway's signature, then publish the message. Return the event ID.

    A missing or wrong signature raises `Forbidden` before the body is read.
    """
    if len(body) > settings.inbound_max_bytes:
        raise MailTooLarge(f"the message is bigger than {settings.inbound_max_bytes} bytes")
    checker = verify or default_verifier(settings)
    if not checker(headers, body):
        raise Forbidden("the gateway's signature does not match this message")
    return await publish(parse(body, received=time.time()))
