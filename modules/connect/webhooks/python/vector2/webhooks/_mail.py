"""Declarations for a timestamp-signed inbound mail gateway."""

from dataclasses import dataclass, field
from typing import Annotated

from vector2 import MaxLen

from vector2.webhooks._senders import Hmac

# The limits of the module (`incoming/mail/mod.rs`). Without them a text has at
# most 4096 characters, and a longer mail would not fit.
_Address = Annotated[str, MaxLen(320)]
_Header = Annotated[str, MaxLen(998)]
_Body = Annotated[str, MaxLen(32768)]
_Content = Annotated[str, MaxLen(174764)]


class MailGateway(Hmac):
    """A trusted gateway delivering base64 MIME in signed JSON."""


@dataclass(frozen=True, slots=True)
class MailAttachment:
    """An attachment: a safe display name and its content in base64."""

    name: _Header
    media_type: _Header
    data: _Content = field(repr=False)


@dataclass(frozen=True, slots=True)
class InboundMail:
    """Message content and authentication results reported by the gateway.
    `sender` is what the message says, and no proof of who sent it."""

    sender: _Address
    sender_name: _Header = field(repr=False)
    recipients: list[_Address] = field(repr=False)
    subject: _Header = field(repr=False)
    message_id: _Header
    text: _Body = field(repr=False)
    html: _Body = field(repr=False)
    attachments: list[MailAttachment] = field(repr=False)
    spf: str
    dkim: str
    dmarc: str
    automatic: bool
