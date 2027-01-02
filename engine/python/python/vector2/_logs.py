"""What every log line gets: the values of `secrets.toml` hidden, and the id of
the request that wrote it. A line that no handler of the app takes is written as
`[server] log` says."""

import contextvars
import logging
import sys
import traceback

from vector2._engine import json_line, printable, redact

# The `Tag` of the request or the run of work that runs here. The engine sets it.
request = contextvars.ContextVar("vector2_request", default=None)


def following():
    """An empty context for what runs after a request: only the lines name it."""
    context = contextvars.Context()
    if (tag := request.get()) is not None:
        context.run(request.set, tag)
    return context


def install():
    """Every record gets `request_id`."""
    make_record = logging.Logger.makeRecord

    # After `extra=` is in, so an app that gives its own `request_id` keeps it.
    def tagged(*args, **kwargs):
        record = make_record(*args, **kwargs)
        if "request_id" not in record.__dict__:
            tag = request.get()
            record.request_id = "-" if tag is None else tag.request_id
        return record

    logging.Logger.makeRecord = tagged


def hide():
    """For an app with secrets: they are taken out of every line and traceback."""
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


def use(form, from_info=False):
    """`[server] log`: how a line is written while the app configures no logging.
    `from_info`: Vector Studio reads the lines, so INFO is written too."""
    level = logging.INFO if from_info else logging.WARNING
    # `info()` is dropped at the root logger before any handler sees it.
    if from_info and not logging.root.handlers and logging.root.level == logging.WARNING:
        logging.root.setLevel(logging.INFO)
    logging.lastResort = _LastResort(level)
    logging.lastResort.setFormatter(_Json() if form == "json" else _Text())


class _LastResort(logging.Handler):
    def emit(self, record):
        try:
            print(self.format(record), file=sys.stderr, flush=True)
        except Exception:
            self.handleError(record)


class _Text(logging.Formatter):
    def format(self, record):
        return printable(super().format(record))

    def formatMessage(self, record):
        line = record.getMessage()
        identity = getattr(record, "request_id", "-")
        return line if identity == "-" else f"{line} request_id={identity}"


class _Json(logging.Formatter):
    def format(self, record):
        exception = record.exc_text
        if exception is None and record.exc_info:
            exception = self.formatException(record.exc_info)
        if record.stack_info:
            exception = "\n".join(filter(None, (exception, record.stack_info)))
        identity = getattr(record, "request_id", "-")
        tag = request.get()
        return json_line(
            record.created,
            record.levelname,
            record.name,
            record.getMessage(),
            None if identity == "-" else str(identity),
            tag,
            exception,
        )


def print_exception(kind, error, trace):
    print(redact("".join(traceback.format_exception(kind, error, trace))), end="", file=sys.stderr, flush=True)
