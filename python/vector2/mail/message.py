"""Build one message: headers, text and HTML bodies, attachments, and the size limits.

`build` returns an `Envelope` with the exact bytes to submit. The job payload
is the envelope as JSON, so the worker sends the same bytes on every retry.
"""

import base64
import binascii
import email.policy
import email.utils
import html
import json
import mimetypes
import re
import string
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from email.message import EmailMessage
from pathlib import PurePosixPath

from vector2.mail.errors import MailInvalid, MailRejected
from vector2.mail.headers import one_line, plain_address
from vector2.mail.settings import MailSettings

_CONTENT_TYPE = re.compile(r"[a-z0-9][a-z0-9!#$&^_.+-]{0,126}/[a-z0-9][a-z0-9!#$&^_.+-]{0,126}")
_FILENAME_BAD = frozenset('"<>|:*?\\')
PAYLOAD_VERSION = 1


@dataclass(frozen=True, slots=True)
class Attachment:
    """A file to attach. `filename` is the name the reader sees, not a path."""

    filename: str
    data: bytes
    content_type: str | None = None


@dataclass(frozen=True, slots=True)
class Message:
    """One message to send. `to`, `cc` and `bcc` take plain addresses. `text` is required."""

    to: Sequence[str]
    subject: str
    text: str
    html: str | None = None
    cc: Sequence[str] = ()
    bcc: Sequence[str] = ()
    reply_to: str | None = None
    attachments: Sequence[Attachment] = ()


@dataclass(frozen=True, slots=True)
class Envelope:
    """What the relay gets: the sender, every recipient (bcc too), and the message bytes."""

    sender: str
    recipients: tuple[str, ...]
    data: bytes


def render(template: str, values: Mapping[str, object], *, html_safe: bool = False) -> str:
    """Fill `$name` placeholders, such as "Hello $name". With `html_safe`, values are escaped for HTML.

    A missing value or a stray `$` raises `MailInvalid`. Nothing else is evaluated."""
    if type(template) is not str:
        raise MailInvalid("template: use text")
    escape = html.escape if html_safe else str
    try:
        return string.Template(template).substitute({key: escape(str(value)) for key, value in values.items()})
    except KeyError as error:
        raise MailInvalid(f"template: no value for ${error.args[0]}") from None
    except ValueError:
        raise MailInvalid("template: a $ must be followed by a name, or written as $$") from None


def _file_name(value: object) -> str:
    if type(value) is not str:
        raise MailInvalid("attachment: use a file name as text")
    base = PurePosixPath(value.replace("\\", "/")).name
    clean = "".join(c for c in base if c.isprintable() and c not in _FILENAME_BAD).strip(" .")[:200]
    if not clean:
        raise MailInvalid("attachment: give the file a name")
    return clean


def build(message: Message, settings: MailSettings) -> Envelope:
    """Check the message against the settings and return the bytes to submit."""
    sender = plain_address(settings.sender, "[mail].sender")
    to = [plain_address(a, "to") for a in message.to]
    cc = [plain_address(a, "cc") for a in message.cc]
    bcc = [plain_address(a, "bcc") for a in message.bcc]
    if not to:
        raise MailInvalid("to: send to at least one address")
    recipients = tuple(dict.fromkeys([*to, *cc, *bcc]))
    if len(recipients) > settings.max_recipients:
        raise MailInvalid(f"recipients: at most {settings.max_recipients} addresses in one message")
    subject = one_line(message.subject, "subject", 200)
    if type(message.text) is not str or "\0" in message.text:
        raise MailInvalid("text: use text without NUL bytes")
    if message.html is not None and (type(message.html) is not str or "\0" in message.html):
        raise MailInvalid("html: use text without NUL bytes")

    mail = EmailMessage()
    mail["From"] = sender
    mail["To"] = ", ".join(to)
    if cc:
        mail["Cc"] = ", ".join(cc)
    if message.reply_to is not None:
        mail["Reply-To"] = plain_address(message.reply_to, "reply_to")
    mail["Subject"] = subject
    mail["Date"] = email.utils.format_datetime(datetime.now(timezone.utc))
    mail["Message-ID"] = email.utils.make_msgid(domain=sender.rsplit("@", 1)[1])
    mail.set_content(message.text)
    if message.html is not None:
        mail.add_alternative(message.html, subtype="html")

    total = 0
    for item in message.attachments:
        if not isinstance(item, Attachment) or type(item.data) is not bytes:
            raise MailInvalid("attachment: use Attachment with bytes")
        total += len(item.data)
        if total > settings.max_attachment_bytes:
            raise MailInvalid(f"attachments: at most {settings.max_attachment_bytes} bytes in all")
        kind = (item.content_type or mimetypes.guess_type(item.filename)[0]
                or "application/octet-stream").lower()
        if not _CONTENT_TYPE.fullmatch(kind):
            raise MailInvalid("attachment: give a content type such as application/pdf")
        main, _, sub = kind.partition("/")
        mail.add_attachment(item.data, maintype=main, subtype=sub, filename=_file_name(item.filename))

    data = mail.as_bytes(policy=email.policy.SMTP)
    if len(data) > settings.max_message_bytes:
        raise MailInvalid(f"message: {len(data)} bytes is more than the {settings.max_message_bytes} allowed")
    return Envelope(sender=sender, recipients=recipients, data=data)


def encode_payload(envelope: Envelope) -> str:
    """The stored job payload. It holds the same bytes that the relay gets."""
    return json.dumps(
        {"v": PAYLOAD_VERSION, "sender": envelope.sender, "recipients": list(envelope.recipients),
         "data": base64.b64encode(envelope.data).decode("ascii")},
        separators=(",", ":"),
    )


def decode_payload(text: str) -> Envelope:
    """Read a stored payload back. A broken one is `MailRejected`, which is never retried."""
    try:
        found = json.loads(text)
        if found.get("v") != PAYLOAD_VERSION:
            raise ValueError
        recipients = found["recipients"]
        if not isinstance(recipients, list) or not all(type(r) is str for r in recipients):
            raise ValueError
        return Envelope(sender=str(found["sender"]), recipients=tuple(recipients),
                        data=base64.b64decode(found["data"], validate=True))
    except (ValueError, KeyError, TypeError, AttributeError, binascii.Error):
        raise MailRejected("the stored mail job cannot be read. Enqueue it again") from None
