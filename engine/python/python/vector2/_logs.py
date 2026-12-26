"""Keeps the values of `secrets.toml` out of log messages and tracebacks. The
engine knows the values, and `redact` replaces them."""

import logging
import sys
import traceback

from vector2._engine import redact


def install():
    make = logging.getLogRecordFactory()

    def clean(*args, **kwargs):
        record = make(*args, **kwargs)
        try:
            text = record.getMessage()
        except Exception:
            text = ""  # a wrong format, which logging reports itself
        if (hidden := redact(text)) != text:
            record.msg, record.args = hidden, None
        if record.exc_info and record.exc_info[0]:
            trace = "".join(traceback.format_exception(*record.exc_info)).rstrip("\n")
            if (hidden := redact(trace)) != trace:
                record.exc_text, record.exc_info = hidden, None
        return record

    logging.setLogRecordFactory(clean)
    if sys.excepthook is sys.__excepthook__:
        sys.excepthook = print_exception


def print_exception(kind, error, trace):
    print(redact("".join(traceback.format_exception(kind, error, trace))), end="", file=sys.stderr, flush=True)
