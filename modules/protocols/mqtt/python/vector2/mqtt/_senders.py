"""Who signs. A sender class only declares; every check is done in Rust."""

from dataclasses import dataclass


@dataclass(frozen=True, slots=True)
class Delivery:
    """What is known about one message.

    `id` is the same over all tries of the method. With `sent_id` it is the
    sender's own `v2-id`, and a message with it runs once. Without it the module
    made the id: a message that the broker sends a second time then runs twice,
    and `again` (the DUP flag of MQTT) is only a hint of that."""

    id: str
    topic: str
    again: bool
    sent_id: bool


class Sender:
    """Base of the senders. Use a subclass of `Signed`."""


class Signed(Sender):
    """A sender that signs each message with HMAC-SHA256:

        class Meters(Signed):
            pass

    Its secret is in the vault and its tenant in `[mqtt.meters]`, under the name
    of the class in small letters. Without a signature, use `public=True`."""
