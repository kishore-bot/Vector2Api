"""Who signs. A sender class only declares; every check is done in Rust."""

from dataclasses import dataclass


@dataclass(frozen=True, slots=True)
class Delivery:
    """What the sender says about one call. `id` is the same over all tries of
    the method, `kind` is the name of the event."""

    id: str
    kind: str


class Sender:
    """Base of the senders. Use Stripe, GitHub, Standard, Stored or a subclass
    of Hmac. The secret of a sender is in the vault, under the name of the class
    in small letters."""

    scheme = ""


class Stripe(Sender):
    """`Stripe-Signature: t=...,v1=...`, HMAC-SHA256 over `t.body`."""

    scheme = "stripe"


class GitHub(Sender):
    """`X-Hub-Signature-256`. It signs no time and not the delivery id, so the
    body is remembered too."""

    scheme = "github"


class Standard(Sender):
    """Standard Webhooks, with one secret (`whsec_...`) of the app."""

    scheme = "standard"


class Stored(Sender):
    """Standard Webhooks, with a secret of each tenant: `Webhooks.add_sender`.
    The sender calls `PATH?sender=ID`."""

    scheme = "stored"


class Hmac(Sender):
    """Any sender that signs with HMAC-SHA256:

        class Acme(Hmac):
            signature_header = "x-acme-signature"

    The signed text is `time.body`, or the body alone when `timestamp_header` is
    "". The id and the kind of the event are fields of the body, so the
    signature covers them."""

    scheme = "hmac"
    signature_header = "x-signature"
    timestamp_header = "x-timestamp"
    prefix = "sha256="
    encoding = "hex"
    id_field = "id"
    kind_field = "type"


HMAC_FIELDS = ("signature_header", "timestamp_header", "prefix", "encoding", "id_field", "kind_field")
