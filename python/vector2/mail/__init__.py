"""Outgoing mail through an SMTP relay, and inbound mail through a signed gateway.

`Mailer` is injected with `mail: Mailer`. Sending runs in the durable `MailOutbox`
job, so temporary failures retry with backoff. See `vector2.mail.inbound` for the gateway.
"""

from vector2.mail import part as _part  # noqa: F401, registers the mail part with the core
from vector2.mail.errors import MailInvalid, MailRejected, MailTemporary, MailTooLarge
from vector2.mail.settings import MailSettings

# These need the email package, which loads at their first use (PEP 810).
lazy from vector2.mail.message import Attachment, Message, render
lazy from vector2.mail.send import Mailer

__all__ = [
    "Attachment", "MailInvalid", "MailRejected", "MailSettings", "MailTemporary", "MailTooLarge",
    "Mailer", "Message", "render",
]
