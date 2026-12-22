"""Header and address checks. A value with a line break could add a header, so it is refused."""

import re

from vector2.mail.errors import MailInvalid

_CONTROL = re.compile(r"[\x00-\x1f\x7f]")
_BAD_LOCAL = frozenset(' <>,;:"()[]\\')


def one_line(value: object, field: str, limit: int = 255) -> str:
    """Text for a single header line. Control characters, including line breaks, are refused."""
    if type(value) is not str or not value.strip() or len(value) > limit or _CONTROL.search(value):
        raise MailInvalid(f"{field}: use one line of text up to {limit} characters, with no line breaks")
    return value.strip()


def plain_address(value: object, field: str = "address") -> str:
    """A bare ASCII address such as name@example.com. Display names are not accepted."""
    text = one_line(value, field, 254)
    local, sep, domain = text.partition("@")
    if (not sep or not local or not domain or "@" in domain or not text.isascii()
            or any(c in _BAD_LOCAL for c in text) or "." not in domain
            or domain.startswith(".") or domain.endswith(".") or ".." in text):
        raise MailInvalid(f"{field}: use a plain address such as name@example.com")
    return text
