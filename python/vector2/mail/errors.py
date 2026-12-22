"""Mail errors. The job runner retries every error except `JobArguments`, so the
split below decides what is retried."""

from vector2.core.errors import Invalid, VectorError
from vector2.jobs.api import JobArguments


class MailInvalid(Invalid):
    """The message breaks a rule: a header with a line break, a bad address, or a size limit."""

    code = "E_MAIL_INVALID"


class MailTemporary(VectorError):
    """The relay or the network failed for now (4xx, timeouts, refused connections). The job retries with backoff."""

    status = 503
    code = "E_MAIL_TEMPORARY"


class MailRejected(JobArguments):
    """The relay refused for good (5xx), the TLS check failed, or the stored job cannot be read.

    It subclasses `JobArguments`, which the job runner never retries."""

    code = "E_MAIL_REJECTED"


class MailTooLarge(VectorError):
    """An inbound message is bigger than `[mail].inbound_max_bytes`."""

    status = 413
    code = "E_MAIL_TOO_LARGE"
