"""`Secret`, and keeping the values of the vault out of logs."""

import hmac
import logging
import re
import sys
import traceback
from urllib.parse import quote

REDACTED = "<REDACTED>"


class Secret:
    """A text that does not show itself. Only `reveal()` gives it.

    In a class with `@settings` it comes from the vault. In a request body it
    suits a password: it appears in no log and in no answer.
    """

    __slots__ = ("_value",)

    def __init__(self, value: str):
        self._value = value

    def reveal(self) -> str:
        return self._value

    def __repr__(self) -> str:
        return REDACTED

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Secret):
            return NotImplemented
        # Takes the same time wherever the difference is.
        return hmac.compare_digest(self._value.encode(), other._value.encode())

    __hash__ = None  # type: ignore[assignment]

    def __copy__(self) -> "Secret":
        return self

    def __deepcopy__(self, memo: object) -> "Secret":
        return self

    def __reduce__(self):
        raise TypeError("a Secret cannot be written to a file or sent to another process")


_hidden: set[str] = set()
_pattern: re.Pattern[str] | None = None


def hide(value: str) -> None:
    """From now on `value` is replaced in log messages and tracebacks."""
    global _pattern
    # As it is, and as a part of an address. Very short ones are everywhere.
    new = {form for form in (value, quote(value, safe="")) if len(form) >= 4} - _hidden
    if not new:
        return
    if _pattern is None:
        _install()
    _hidden.update(new)
    # The longest first, because one can be a part of another.
    _pattern = re.compile("|".join(map(re.escape, sorted(_hidden, key=len, reverse=True))))


def redact(text: str) -> str:
    return _pattern.sub(REDACTED, text) if _pattern else text


def _install() -> None:
    make = logging.getLogRecordFactory()

    def clean(*args, **kwargs) -> logging.LogRecord:
        record = make(*args, **kwargs)
        try:
            text = record.getMessage()
        except Exception:
            text = ""  # a wrong format string, which logging reports itself
        if (hidden := redact(text)) != text:
            record.msg, record.args = hidden, None
        if record.exc_info and record.exc_info[0]:
            trace = "".join(traceback.format_exception(*record.exc_info)).rstrip("\n")
            if (hidden := redact(trace)) != trace:
                record.exc_text, record.exc_info = hidden, None
        return record

    logging.setLogRecordFactory(clean)
    if sys.excepthook is sys.__excepthook__:
        sys.excepthook = lambda *error: print_exception(error[1], error[2])


def print_exception(error: BaseException, trace) -> None:
    text = "".join(traceback.format_exception(type(error), error, trace))
    print(redact(text), end="", file=sys.stderr, flush=True)
