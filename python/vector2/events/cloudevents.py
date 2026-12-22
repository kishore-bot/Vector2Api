"""CloudEvents 1.0 envelopes for published events, and for webhooks later.

Spec: CloudEvents 1.0 (JSON event format and HTTP protocol binding, structured
mode `application/cloudevents+json` and binary mode with `ce-` headers). The
exact patch version was NOT verified in the session that wrote this code.
Binary mode refuses non-ASCII attribute values instead of encoding them.

Use `CloudEventRelay` as the `relay=` of an App. It gets every published event
through the existing EventRelay hook and hands the envelope to a sink. Webhook
delivery is not built yet (P63), so this module only provides the envelope.
"""

import base64
import binascii
import dataclasses
import inspect
import json
import re
import uuid
from collections.abc import Awaitable, Callable, Mapping
from datetime import datetime, timezone

from vector2.core.errors import StartupError, VectorError

SPECVERSION = "1.0"
STRUCTURED = "application/cloudevents+json"
BINARY_PREFIX = "ce-"
DEFAULT_MAX_BYTES = 65536
_EXTENSION = re.compile(r"[a-z0-9]{1,20}")
_REFERENCE = re.compile(r"[^\s<>\"{}|\\^`\x00-\x1f\x7f]+")
_CORE = frozenset({"id", "source", "specversion", "type", "datacontenttype", "dataschema",
                   "subject", "time", "data", "data_base64"})
_BINARY_ATTRIBUTES = ("id", "source", "type", "specversion", "time", "subject", "dataschema")
_JSON_TYPE = re.compile(r"application/([\w.+-]*\+)?json", re.IGNORECASE)

Sink = Callable[[dict, bytes], Awaitable[None]]


class CloudEventError(VectorError):
    """A CloudEvent does not follow the 1.0 rules."""

    status = 400
    code = "E_CLOUDEVENT"


def build(event_type: str, source: str, data: object, *, id: str | None = None,
          subject: str | None = None, time: datetime | None = None,
          extensions: Mapping[str, str | int | bool] | None = None,
          max_bytes: int = DEFAULT_MAX_BYTES) -> dict:
    """Make a validated envelope. Bytes become `data_base64`; other values become `data` as JSON."""
    event: dict = {
        "specversion": SPECVERSION,
        "id": id if id is not None else str(uuid.uuid4()),
        "source": source,
        "type": event_type,
        "time": (time or datetime.now(timezone.utc)).isoformat(),
    }
    if subject is not None:
        event["subject"] = subject
    if isinstance(data, (bytes, bytearray)):
        event["datacontenttype"] = "application/octet-stream"
        event["data_base64"] = base64.b64encode(bytes(data)).decode("ascii")
    else:
        event["datacontenttype"] = "application/json"
        event["data"] = data
    extra = dict(extensions or {})
    if set(extra) & set(event):
        raise CloudEventError("Extensions cannot replace a CloudEvents attribute.")
    event.update(extra)
    return validate(event, max_bytes=max_bytes)


def validate(event: object, *, max_bytes: int = DEFAULT_MAX_BYTES) -> dict:
    """Check the attributes of a CloudEvent 1.0. Returns a shallow copy."""
    if not isinstance(event, Mapping):
        raise CloudEventError("A CloudEvent is a JSON object.")
    if event.get("specversion") != SPECVERSION:
        raise CloudEventError("Set specversion to 1.0.")
    for name in ("id", "source", "type"):
        value = event.get(name)
        if not isinstance(value, str) or not value:
            raise CloudEventError(f"Set {name} to a non-empty string.")
    if len(event["id"]) > 1024 or len(event["type"]) > 1024:
        raise CloudEventError("Keep id and type within 1024 characters.")
    if _REFERENCE.fullmatch(event["source"]) is None:
        raise CloudEventError("Set source to a URI reference without spaces or control characters.")
    for name in ("datacontenttype", "subject"):
        if name in event and (not isinstance(event[name], str) or not event[name]):
            raise CloudEventError(f"Set {name} to a non-empty string.")
    if "dataschema" in event and _REFERENCE.fullmatch(str(event["dataschema"])) is None:
        raise CloudEventError("Set dataschema to a URI reference.")
    if "time" in event:
        try:
            moment = datetime.fromisoformat(str(event["time"]).replace("Z", "+00:00"))
        except ValueError:
            raise CloudEventError("Set time to an RFC 3339 timestamp.") from None
        if moment.tzinfo is None:
            raise CloudEventError("Set time with a time zone offset.")
    if "data" in event and "data_base64" in event:
        raise CloudEventError("Use either data or data_base64, not both.")
    if "data_base64" in event:
        try:
            base64.b64decode(str(event["data_base64"]), validate=True)
        except (binascii.Error, ValueError, TypeError):
            raise CloudEventError("Set data_base64 to valid base64.") from None
    for name, value in event.items():
        if name in _CORE:
            continue
        if not _EXTENSION.fullmatch(name) or not isinstance(value, (str, int, bool)):
            raise CloudEventError(f"Extension {name!r} needs a lowercase name of 1 to 20 letters or digits "
                                  "and a string, integer or boolean value.")
    if len(json.dumps(event, default=str).encode("utf-8")) > max_bytes:
        raise CloudEventError(f"Keep the event within {max_bytes} bytes.")
    return dict(event)


def to_structured(event: Mapping, *, max_bytes: int = DEFAULT_MAX_BYTES) -> tuple[dict, bytes]:
    """Structured mode: the whole event is one JSON body. Returns (headers, body)."""
    checked = validate(event, max_bytes=max_bytes)
    body = json.dumps(checked, sort_keys=True, separators=(",", ":"), default=str).encode("utf-8")
    return {"content-type": STRUCTURED}, body


def to_binary(event: Mapping, *, max_bytes: int = DEFAULT_MAX_BYTES) -> tuple[dict, bytes]:
    """Binary mode: attributes go in `ce-` headers and data is the body. Returns (headers, body)."""
    checked = validate(event, max_bytes=max_bytes)
    headers = {}
    for name, value in checked.items():
        if name in ("datacontenttype", "data", "data_base64"):
            continue
        text = ("true" if value else "false") if isinstance(value, bool) else str(value)
        if not text.isascii():
            raise CloudEventError(f"Use ASCII for the binary header {name!r}, or send structured mode.")
        headers[BINARY_PREFIX + name] = text
    if "data_base64" in checked:
        body = base64.b64decode(checked["data_base64"])
        content_type = checked.get("datacontenttype", "application/octet-stream")
    elif "data" in checked:
        data = checked["data"]
        if isinstance(data, str) and not _JSON_TYPE.fullmatch(checked.get("datacontenttype", "text/plain")):
            body = data.encode("utf-8")
            content_type = checked.get("datacontenttype", "text/plain; charset=utf-8")
        else:
            body = json.dumps(data, separators=(",", ":"), default=str).encode("utf-8")
            content_type = checked.get("datacontenttype", "application/json")
    else:
        body = b""
        content_type = checked.get("datacontenttype", "")
    if content_type:
        headers["content-type"] = content_type
    return headers, body


def from_structured(body: bytes, content_type: str | None, *, max_bytes: int = DEFAULT_MAX_BYTES) -> dict:
    """Read a structured-mode body. The content type must be the CloudEvents JSON type."""
    if content_type is None or content_type.split(";", 1)[0].strip().lower() != STRUCTURED:
        raise CloudEventError(f"Send structured events as {STRUCTURED}.")
    if len(body) > max_bytes:
        raise CloudEventError(f"Keep the event within {max_bytes} bytes.")
    try:
        event = json.loads(body)
    except ValueError:
        raise CloudEventError("The body is not valid JSON.") from None
    return validate(event, max_bytes=max_bytes)


def from_binary(headers: Mapping[str, str], body: bytes, *, max_bytes: int = DEFAULT_MAX_BYTES) -> dict:
    """Read a binary-mode message: `ce-` headers plus the body as data."""
    if len(body) > max_bytes:
        raise CloudEventError(f"Keep the event within {max_bytes} bytes.")
    lowered = {name.lower(): value for name, value in headers.items()}
    event: dict = {}
    for name, value in lowered.items():
        if not name.startswith(BINARY_PREFIX):
            continue
        attribute = name[len(BINARY_PREFIX):]
        if attribute in _BINARY_ATTRIBUTES or (attribute not in ("data", "data_base64")
                                               and _EXTENSION.fullmatch(attribute)):
            event[attribute] = value
    content_type = lowered.get("content-type")
    if content_type is not None:
        event["datacontenttype"] = content_type
    if body:
        base_type = (content_type or "").split(";", 1)[0].strip().lower()
        if _JSON_TYPE.fullmatch(base_type):
            try:
                event["data"] = json.loads(body)
            except ValueError:
                raise CloudEventError("The body is not valid JSON for its content type.") from None
        elif base_type.startswith("text/"):
            try:
                event["data"] = body.decode("utf-8")
            except UnicodeDecodeError:
                raise CloudEventError("The text body is not valid UTF-8.") from None
        else:
            event["data_base64"] = base64.b64encode(body).decode("ascii")
    return validate(event, max_bytes=max_bytes)


class CloudEventRelay:
    """An EventRelay that wraps each published event in a CloudEvent and gives it to `sink`.

    `sink(headers, body)` is an async function, for example one that posts to a
    broker or to a webhook receiver. Its failures are raised to the event
    listener's retry machinery, as for any relay."""

    def __init__(self, sink: Sink, *, source: str, mode: str = "structured",
                 max_bytes: int = DEFAULT_MAX_BYTES):
        if not inspect.iscoroutinefunction(sink):
            raise StartupError("Pass an async sink(headers, body) to CloudEventRelay.")
        if mode not in ("structured", "binary"):
            raise StartupError("Choose the CloudEvents mode: structured or binary.")
        if _REFERENCE.fullmatch(source) is None:
            raise StartupError("Set the CloudEvents source to a URI reference.")
        self._sink = sink
        self._source = source
        self._mode = mode
        self._max_bytes = max_bytes

    async def send(self, event_id: str, event: object) -> None:
        """Wrap the event with its stable ID and send it."""
        if not dataclasses.is_dataclass(event) or isinstance(event, type):
            raise CloudEventError("Publish events declared with @event.")
        if isinstance(event, Mapping):
            name, payload = "Event", dict(event)  # The bus may pass decoded values.
        elif dataclasses.is_dataclass(event) and not isinstance(event, type):
            name, payload = type(event).__name__, dataclasses.asdict(event)
        else:
            raise CloudEventError("Publish events declared with @event.")
        envelope = build(f"vector2.event.{name}", self._source, payload,
                         id=str(event_id), max_bytes=self._max_bytes)
        if self._mode == "structured":
            headers, body = to_structured(envelope, max_bytes=self._max_bytes)
        else:
            headers, body = to_binary(envelope, max_bytes=self._max_bytes)
        await self._sink(headers, body)
