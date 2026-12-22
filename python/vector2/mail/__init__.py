"""Outgoing mail through an SMTP relay, and inbound mail through a signed gateway.

`Mailer` is injected with `mail: Mailer`. Sending runs in the durable `MailOutbox`
job, so temporary failures retry with backoff. See `vector2.mail.inbound` for the gateway.
"""

from vector2.mail.errors import MailInvalid, MailRejected, MailTemporary, MailTooLarge
from vector2.mail.message import Attachment, Message, render
from vector2.mail.send import Mailer
from vector2.mail.settings import MailSettings

__all__ = [
    "Attachment", "MailInvalid", "MailRejected", "MailSettings", "MailTemporary", "MailTooLarge",
    "Mailer", "Message", "render",
]
