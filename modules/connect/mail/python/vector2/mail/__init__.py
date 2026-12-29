"""Mail over SMTP. Declarations only: the work is done in Rust, by the module `mail`.

    await Mailer().send(Message(to=["ann@example.com"], subject="Hello", text="Hi Ann"))

The settings are the `[mail]` section of vector.toml; the password comes from the
vault (`vector2 secrets set mail.password`). A refused message sends nothing. The
error text starts with the code, which says whether the relay may already have the mail:

- a bad message or setting (E_VALIDATION): nothing was sent; the text names the field to fix.
- `relay_refused`: the relay refused for good; nothing was sent.
- `relay_unavailable`: nothing was sent; it is safe to send again later.
- `relay_unknown`: the relay may have taken the mail; check before sending again.
"""

import inspect
from collections.abc import Sequence
from dataclasses import dataclass

from vector2 import _engine

__all__ = ["Attachment", "Mailer", "Message"]


@dataclass(frozen=True, slots=True)
class Attachment:
    """A file to attach. `filename` is the name the reader sees, not a path.
    `content_type` may be left out: it is then guessed from the file name."""

    filename: str
    data: bytes
    content_type: str | None = None


@dataclass(frozen=True, slots=True)
class Message:
    """One message. Plain addresses only (name@example.com). `text` is required;
    `html` adds an HTML part. Bcc addresses get the mail but are not in the headers."""

    to: Sequence[str]
    subject: str
    text: str
    html: str | None = None
    cc: Sequence[str] = ()
    bcc: Sequence[str] = ()
    reply_to: str | None = None
    attachments: Sequence[Attachment] = ()


class Mailer:
    """Sends mail. Ask for it by type, or create one where you need it; it holds no state."""

    def __init__(self, entry: str = ""):
        self._entry = entry

    async def send(self, message: Message, *, key: str | None = None) -> str:
        """Sends the message now and returns its Message-ID.

        With `key`, the Message-ID is derived from it, so the same key always gives the
        same id. The relay does not drop a second send of the same key: check first."""
        reply = _engine.module_ask("mail.send/1", (message, key), str, self._entry)
        if inspect.isawaitable(reply):
            reply = await reply
        return reply
