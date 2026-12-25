"""The error of a message that was not taken."""

from vector2.core.errors import VectorError


class NotifyError(VectorError):
    """The provider did not take the message. The text has the status only,
    never the number, the token or the provider's answer."""

    status = 502
    code = "E_NOTIFY"
