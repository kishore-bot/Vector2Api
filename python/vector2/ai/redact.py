"""Replace emails, phone numbers and literal strings before text goes to a model or a remote tool.

`Redaction` holds a map for one request: `redact` gives placeholders such as `[EMAIL_1]`, and
`restore` puts the originals back into the reply. The patterns are fixed here, not written by the
app, and each is a single bounded pass over the text, so matching cannot backtrack badly.
Phone numbers are matched by digit count, so an unusual number format can be missed and a long
number that is not a phone can be replaced. Literal strings are matched exactly, case-sensitive.
"""

import re

from vector2.core.errors import Invalid, Overloaded

MAX_TEXT = 65536
MAX_LITERALS = 32
MAX_LITERAL = 200
MAX_MAPPED = 256
_EMAIL = re.compile(
    r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63}){1,4}"
)
_PHONE = re.compile(r"\+?[0-9](?:[ .()-]?[0-9]){6,14}")


class Redaction:
    """One request's redaction state. Create one per request and do not share it."""

    def __init__(self, literals=()):
        literals = tuple(literals)
        if len(literals) > MAX_LITERALS or any(
            type(v) is not str or not v or len(v) > MAX_LITERAL for v in literals
        ):
            raise Invalid("Give up to 32 literal strings of 1 to 200 characters.")
        # Longest first, so a literal that contains another one is replaced whole.
        self._literals = tuple(sorted(set(literals), key=len, reverse=True))
        self._original: dict[str, str] = {}
        self._placeholder: dict[tuple[str, str], str] = {}
        self._count: dict[str, int] = {}

    def redact(self, text: str) -> str:
        if type(text) is not str or len(text) > MAX_TEXT:
            raise Invalid("Redact text of at most 64 KiB.")
        for literal in self._literals:
            if literal in text:
                text = text.replace(literal, self._token("TEXT", literal))
        text = _EMAIL.sub(lambda m: self._token("EMAIL", m.group(0)), text)
        return _PHONE.sub(lambda m: self._token("PHONE", m.group(0)), text)

    def restore(self, text: str) -> str:
        if type(text) is not str or len(text) > MAX_TEXT:
            raise Invalid("Restore text of at most 64 KiB.")
        for placeholder, original in self._original.items():
            if placeholder in text:
                text = text.replace(placeholder, original)
        return text

    def _token(self, kind: str, value: str) -> str:
        key = (kind, value)
        if key not in self._placeholder:
            if len(self._original) >= MAX_MAPPED:
                raise Overloaded("Too many values to redact in one request.")
            self._count[kind] = self._count.get(kind, 0) + 1
            placeholder = f"[{kind}_{self._count[kind]}]"
            self._placeholder[key] = placeholder
            self._original[placeholder] = value
        return self._placeholder[key]
