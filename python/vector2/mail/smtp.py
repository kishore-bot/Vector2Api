"""The SMTP submission. It blocks, so the job runs it in the mail pool, never on the event loop.

Replies map to the job runner's retry rule: 4xx and network errors raise
`MailTemporary` (retried with backoff); 5xx and TLS failures raise
`MailRejected` (never retried).
"""

import logging
import smtplib
import ssl

from vector2.mail.errors import MailRejected, MailTemporary
from vector2.mail.message import Envelope
from vector2.mail.settings import MailSettings

log = logging.getLogger("vector2.mail")


def tls_context(settings: MailSettings) -> ssl.SSLContext:
    """TLS 1.2 or newer, with the certificate and host name checked unless the settings say otherwise."""
    context = ssl.create_default_context(cafile=settings.ca_file)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    if not settings.verify_certificates:
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
    return context


def submit(settings: MailSettings, envelope: Envelope) -> int:
    """Send the bytes to the relay. Return how many recipients the relay refused.

    If some recipients are accepted, the message counts as sent, so a retry
    cannot deliver it twice. Only a total refusal raises."""
    if not settings.host:
        raise MailRejected("[mail] has no host. Set the relay in vector.toml")
    context = tls_context(settings)
    try:
        client = _open(settings, context)
        try:
            if settings.username is not None and settings.password is not None:
                client.login(settings.username, settings.password.reveal())
            refused = client.sendmail(envelope.sender, list(envelope.recipients), envelope.data)
        finally:
            _close(client)
    except (MailTemporary, MailRejected):
        raise
    except Exception as error:
        mapped = classify(error)
        if mapped is None:
            raise
        raise mapped from error
    if refused:
        log.warning("mail: the relay refused %d of %d recipients", len(refused), len(envelope.recipients))
    return len(refused)


def _open(settings: MailSettings, context: ssl.SSLContext) -> smtplib.SMTP:
    if settings.tls == "implicit":
        return smtplib.SMTP_SSL(settings.host, settings.port, timeout=settings.timeout, context=context)
    client = smtplib.SMTP(settings.host, settings.port, timeout=settings.timeout)
    try:
        if settings.tls == "starttls":
            client.ehlo()
            if not client.has_extn("starttls"):
                raise MailRejected("the relay does not offer STARTTLS. Use a relay with TLS")
            client.starttls(context=context)
            client.ehlo()
    except BaseException:
        client.close()
        raise
    return client


def _close(client: smtplib.SMTP) -> None:
    try:
        client.quit()
    except (smtplib.SMTPException, OSError):
        client.close()


def classify(error: BaseException) -> MailTemporary | MailRejected | None:
    """The mail error for a relay or network error. None means it is not a mail error."""
    if isinstance(error, smtplib.SMTPRecipientsRefused):
        codes = {code for code, _ in error.recipients.values()}
        if codes and all(500 <= code <= 599 for code in codes):
            return MailRejected("the relay refused every recipient for good")
        return MailTemporary("the relay refused every recipient for now")
    if isinstance(error, ssl.SSLCertVerificationError):
        return MailRejected("the relay's TLS certificate did not check out. Fix the certificate or ca_file")
    if isinstance(error, smtplib.SMTPResponseException):
        if 500 <= error.smtp_code <= 599:
            return MailRejected(f"the relay refused for good: {error.smtp_code}")
        return MailTemporary(f"the relay replied {error.smtp_code}; it will be retried")
    if isinstance(error, smtplib.SMTPNotSupportedError):
        return MailRejected("the relay does not support a command the client needs")
    if isinstance(error, (smtplib.SMTPException, OSError, TimeoutError)):
        return MailTemporary("the relay could not be reached or dropped the connection; it will be retried")
    return None
