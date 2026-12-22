"""The event that an inbound mail gateway publishes for each message it accepts."""

from vector2.events.api import event


@event
class InboundMail:
    """One message from the gateway. `text` is cut to 32 KiB and attachments are not included."""

    sender: str
    recipients: list[str]
    subject: str
    text: str
    message_id: str
    received: float
