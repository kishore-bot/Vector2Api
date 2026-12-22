"""`[mail]` in vector.toml: the SMTP relay for outgoing mail, and the gateway secret for inbound mail.

The release flavor refuses plain connections, unauthenticated submission and
certificates that are not checked. The password comes from the vault:
`vector secrets set mail.password`.
"""

from typing import Annotated, Literal

from vector2.config.levels import refused
from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.errors import StartupError
from vector2.core.unit import Range
from vector2.mail.errors import MailInvalid
from vector2.mail.headers import plain_address

# A job stores the whole message in its payload, and the job store holds 64 KiB.
# Base64 adds a third, so the raw message stays under 40 KiB.
MAX_MESSAGE_BYTES = 40 * 1024
MIN_SECRET_BYTES = 32


@settings("mail")
class MailSettings:
    """Sizes are in bytes, times in seconds."""

    host: str = ""
    port: Annotated[int, Range(1, 65535)] = 587
    # starttls: port 587, plain then upgraded. implicit: port 465, TLS from the start.
    # none: plain text, dev only.
    tls: Literal["starttls", "implicit", "none"] = "starttls"
    username: str | None = None
    password: Secret | None = None
    # The envelope and header sender, such as "noreply@example.com".
    sender: str = ""
    verify_certificates: bool = True
    ca_file: str | None = None
    timeout: Annotated[float, Range(1, 120)] = 20.0
    max_recipients: Annotated[int, Range(1, 100)] = 50
    max_message_bytes: Annotated[int, Range(1024, MAX_MESSAGE_BYTES)] = MAX_MESSAGE_BYTES
    # All attachments of one message together.
    max_attachment_bytes: Annotated[int, Range(1, MAX_MESSAGE_BYTES)] = 30 * 1024
    # The shared secret of the inbound gateway. Inbound mail is off without it.
    inbound_secret: Secret | None = None
    inbound_tolerance: Annotated[int, Range(1, 3600)] = 300
    inbound_max_bytes: Annotated[int, Range(1024, 256 * 1024)] = 128 * 1024
    # The POST route for the gateway. Served only when inbound_secret is set.
    inbound_path: str = "/mail/inbound"


def check(found: MailSettings, flavor: str) -> None:
    """Refuse a `[mail]` section that is unsafe or incomplete. Release is strict."""
    if not found.host or any(c.isspace() for c in found.host) or not found.host.isascii():
        raise StartupError("vector.toml [mail].host needs the relay's host name, such as smtp.example.com")
    try:
        plain_address(found.sender, "[mail].sender")
    except MailInvalid:
        raise StartupError("vector.toml [mail].sender needs one plain address") from None
    if (found.username is None) != (found.password is None):
        raise StartupError("vector.toml [mail] needs both username and password, or neither")
    if found.tls == "none":
        if found.username is not None:
            raise StartupError('vector.toml [mail] sends the password only over TLS. Use tls = "starttls"')
        if refused("mail.plain", flavor):
            raise StartupError('vector.toml [mail]: release refuses tls = "none". Use "starttls" or "implicit"')
    if found.tls == "starttls" and found.port == 465:
        raise StartupError('vector.toml [mail]: port 465 uses implicit TLS. Set tls = "implicit"')
    if refused("mail.unauthenticated", flavor) and found.username is None:
        raise StartupError("vector.toml [mail]: release refuses unauthenticated submission. Set username and password")
    if refused("mail.no_verify", flavor) and not found.verify_certificates:
        raise StartupError("vector.toml [mail]: release refuses verify_certificates = false")
    if found.max_attachment_bytes > found.max_message_bytes:
        raise StartupError("vector.toml [mail]: max_attachment_bytes cannot be more than max_message_bytes")
    if not found.inbound_path.startswith("/") or found.inbound_path.endswith("/") or found.inbound_path == "/":
        raise StartupError("vector.toml [mail].inbound_path must start with / and must not end with /")
    if found.inbound_secret is not None and len(found.inbound_secret.reveal().encode()) < MIN_SECRET_BYTES:
        raise StartupError(f"vector.toml [mail]: inbound_secret needs at least {MIN_SECRET_BYTES} bytes")


def read_mail(config) -> MailSettings | None:
    """Read and check `[mail]` when the file has it. `config` is a `Config`."""
    if "mail" not in config.sections:
        return None
    found = config.read("mail", MailSettings)
    check(found, config.flavor)
    return found
