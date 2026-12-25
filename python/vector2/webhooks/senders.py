"""Who signs, and how. A sender is a settings class, so its secret comes from
the vault: `vector secrets set stripe.secret`."""

import dataclasses
import hashlib
import hmac
from dataclasses import dataclass
from typing import Annotated, Any

from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.reply import Request
from vector2.core.unit import Range

_MOST_ID = 512


@dataclass(frozen=True, slots=True)
class Delivery:
    """What the sender says about one call. `kind` is the name of the event."""

    id: str
    kind: str


@dataclass(frozen=True)
class Sender:
    """Base of the senders. `old_secret` is the one before, while a new secret is
    put in place: both are accepted. A subclass writes `signed` and `delivery`."""

    secret: Secret
    old_secret: Secret | None = None
    # Days that the receipt of an event is kept. A sender sends an event again for some
    # days only. Where the signature has no time, a copy of a call passes again after this.
    keep_days: Annotated[int, Range(4, 3650)] = dataclasses.field(default=30, kw_only=True)
    # A larger body is refused before anything is computed.
    max_bytes: Annotated[int, Range(1024, 25 * 1024 * 1024)] = 1024 * 1024
    # False: the sender does not sign its event id, so the body is remembered too.
    signed_id = True

    def signed(self, request: Request, now: float) -> bool:
        """True when the signature over the raw body is right, and not too old."""
        raise NotImplementedError

    def delivery(self, request: Request, data: dict[str, Any]) -> Delivery | None:
        """The id and name of the event, or None when the call has none."""
        raise NotImplementedError

    def _matches(self, message: bytes, given: list[str]) -> bool:
        """Every secret against every signature, in constant time."""
        found = False
        for secret in (self.secret, self.old_secret):
            if secret is None:
                continue
            wanted = hmac.new(secret.reveal().encode(), message, hashlib.sha256).hexdigest().encode()
            for one in given:
                found |= hmac.compare_digest(wanted, one.encode("utf-8", "replace"))
        return found


def _delivery(id: object, kind: object) -> Delivery | None:
    if not isinstance(id, str) or not 0 < len(id) <= _MOST_ID:
        return None
    return Delivery(id, kind[:_MOST_ID] if isinstance(kind, str) else "")


def _recent(stamp: str, now: float, tolerance: int) -> bool:
    return stamp.isascii() and stamp.isdigit() and len(stamp) <= 12 and abs(now - int(stamp)) <= tolerance


@settings("stripe")
class Stripe(Sender):
    """`Stripe-Signature: t=...,v1=...`, HMAC-SHA256 over `t.body`.
    See https://docs.stripe.com/webhooks#verify-manually."""

    tolerance: Annotated[int, Range(1, 3600)] = 300

    def signed(self, request: Request, now: float) -> bool:
        pairs = [part.partition("=")[::2] for part in (request.header("stripe-signature") or "").split(",")]
        stamp = next((value for name, value in pairs if name == "t"), "")
        given = [value for name, value in pairs if name == "v1"][:8]
        return _recent(stamp, now, self.tolerance) and self._matches(stamp.encode() + b"." + request.body, given)

    def delivery(self, request: Request, data: dict[str, Any]) -> Delivery | None:
        return _delivery(data.get("id"), data.get("type"))


@settings("github")
class GitHub(Sender):
    """`X-Hub-Signature-256: sha256=...`, HMAC-SHA256 over the body. It has no
    time, and the delivery id is a header that the signature does not cover.
    See https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries."""

    signed_id = False

    def signed(self, request: Request, now: float) -> bool:
        given = request.header("x-hub-signature-256") or ""
        return given.startswith("sha256=") and self._matches(request.body, [given.removeprefix("sha256=")])

    def delivery(self, request: Request, data: dict[str, Any]) -> Delivery | None:
        return _delivery(request.header("x-github-delivery"), request.header("x-github-event"))


@dataclasses.dataclass(frozen=True)
class Hmac(Sender):
    """For any sender that signs with HMAC-SHA256 in hex. Give it a section:

        @settings("acme")
        class Acme(Hmac):
            signature_header: str = "x-acme-signature"

    The signed text is `time.body`, or the body alone when `timestamp_header` is
    empty. The event id is read from the body, so the signature covers it."""

    signature_header: str = "x-signature"
    timestamp_header: str = "x-timestamp"
    prefix: str = "sha256="
    id_field: str = "id"
    kind_field: str = "type"
    tolerance: Annotated[int, Range(1, 3600)] = 300

    def signed(self, request: Request, now: float) -> bool:
        given = request.header(self.signature_header) or ""
        if not given.startswith(self.prefix):
            return False
        message = request.body
        if self.timestamp_header:
            stamp = request.header(self.timestamp_header) or ""
            if not _recent(stamp, now, self.tolerance):
                return False
            message = stamp.encode() + b"." + message
        return self._matches(message, [given[len(self.prefix):]])

    def delivery(self, request: Request, data: dict[str, Any]) -> Delivery | None:
        return _delivery(data.get(self.id_field), data.get(self.kind_field))
