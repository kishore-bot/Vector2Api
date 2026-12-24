"""Named connections to remote AI services, declared in `vector.toml`, used through one typed field.

    [connect.weather]
    kind = "mcp"                          # "mcp", "a2a" or "utcp"
    url = "https://weather.example/mcp"   # HTTPS only; the host is the only host it may reach
    tools = ["forecast"]                  # explicit allow list, required
    pins = { forecast = "sha256:..." }    # one digest per allowed tool; `vector connect pins weather` prints them
    timeout = 5                           # seconds, up to 30
    parallel = 4                          # calls in flight at once, up to 16
    token = "WEATHER_TOKEN"               # the NAME of a vault secret, never the value
    version = "auto"                      # A2A only: "auto" (from the agent card), "1.0" or "0.3"

The app asks for `connect: Connections` and calls `await self.connect.call("weather", "forecast", {...})`.
The answer is a `Result(data, text)`. `call(..., into=SomeDataclass)` checks `data` with the framework's
type check and returns it as that class. Remote tools are named `weather.forecast`, so a remote name can
never shadow a local operation. `Connections.invoke_for(local)` gives an `@agent` one `invoke`.

Nothing is sent at startup. Each schema listing and call fetches the connection's tools and checks
all its pins. A tool whose description or input schema changed since it was pinned is refused.

Rules: the caller's own token is never sent (only the connection's vault token is); the caller is
never read from remote data; remote descriptions and results are untrusted and checked against a
small JSON Schema subset (see `_schema_ok`); no call is retried; errors never contain arguments,
results, session ids or tokens.
"""

import asyncio
import json
import math
import re
import uuid
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import date, datetime
from hashlib import sha256
from types import MappingProxyType
from typing import Any

from vector2.ai.gateway import _structured
from vector2.ai.mcp_client import _META, _VERSION, _sse
from vector2.ai.run import use
from vector2.config.secret import Secret
from vector2.core.errors import (
    DeadlineExceeded,
    Forbidden,
    Invalid,
    Overloaded,
    StartupError,
    Unavailable,
)
from vector2.protocols.a2a import A2AClient, answer_of
from vector2.protocols.remote import (
    MAX_TEXT,
    RemoteClient,
    RemoteError,
    RemoteStatus,
    Reply,
    checked_url,
)
from vector2.protocols.utcp import UTCPClient

KINDS = frozenset({"mcp", "a2a", "utcp"})
MAX_CONNECTIONS = 16
MAX_TOOLS = 32
MAX_ARGUMENT_BYTES = 65536
MAX_STRING = 4096
MAX_DESCRIPTION = 8192  # the pin covers the whole description, so it has a limit too
SHOWN_DESCRIPTION = 1024  # what the agent is shown
MAX_LISTED = 256  # tools across all pages of one tools/list
MAX_PAGES = 8
MAX_CURSOR = 256
CHECK_STEPS = 20000  # nodes checked for one argument value
# The handshake version we offer on the older streamable HTTP path; the server may answer any of these.
HANDSHAKE_VERSION = "2025-11-25"
HANDSHAKE_VERSIONS = frozenset({"2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"})
_LEGACY_CODES = frozenset({-32022, -32601})  # UNSUPPORTED_PROTOCOL_VERSION, METHOD_NOT_FOUND
_CONNECTION = re.compile(r"[a-z][a-z0-9_]{0,31}\Z")
_REMOTE_TOOL = re.compile(r"[A-Za-z][A-Za-z0-9_.-]{0,63}\Z")
_SECRET_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,63}\Z")
_DIGEST = re.compile(r"sha256:[0-9a-f]{64}\Z")
_DATE = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}\Z")
_UUID = re.compile(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\Z")
# The JSON Schema keywords this client checks or accepts. Any other keyword refuses the tool.
# Not run here: `pattern` (the server checks it) and `format` other than date, date-time and uuid.
# Annotations only: title, description, default, examples, $comment, $schema.
_SCHEMA_KEYS = frozenset(
    {
        "$schema", "$defs", "$ref", "$comment", "title", "description", "default", "examples",
        "type", "properties", "required", "additionalProperties", "items", "enum", "const",
        "anyOf", "minLength", "maxLength", "pattern", "format", "minimum", "maximum",
        "exclusiveMinimum", "exclusiveMaximum", "minItems", "maxItems",
    }
)
_SCHEMA_TYPES = frozenset({"object", "array", "string", "boolean", "null", "integer", "number"})
_NUMBER_KEYS = ("minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum")
_COUNT_KEYS = ("minLength", "maxLength", "minItems", "maxItems")
_TYPES = {
    "object": dict,
    "array": list,
    "string": str,
    "boolean": bool,
    "null": type(None),
}
_SCHEMA_DEPTH = 12
_REF_PREFIX = "#/$defs/"


def pin_of(name: str, description: str, input_schema: Mapping | None = None) -> str:
    """The digest to write in `pins` for one tool. Pass the whole description, as the remote sent it."""
    text = json.dumps(
        {"name": name, "description": description, "inputSchema": input_schema},
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
        allow_nan=False,
    )
    return "sha256:" + sha256(text.encode("utf-8")).hexdigest()


def safe_text(text: str) -> str:
    """Remote text for a terminal: anything that is not printable (escape codes, bidi marks) is shown as \\x, \\u or \\U."""
    out = []
    for ch in text:
        if ch.isprintable():
            out.append(ch)
        elif ord(ch) < 0x100:
            out.append(f"\\x{ord(ch):02x}")
        elif ord(ch) < 0x10000:
            out.append(f"\\u{ord(ch):04x}")
        else:
            out.append(f"\\U{ord(ch):08x}")
    return "".join(out)


@dataclass(frozen=True, slots=True)
class Spec:
    """One checked `[connect.NAME]` table."""

    name: str
    kind: str
    url: str
    tools: tuple[str, ...]
    pins: Mapping[str, str] = field(default_factory=dict)
    timeout: float = 5.0
    parallel: int = 4
    token_name: str | None = None
    version: str = "auto"


@dataclass(frozen=True, slots=True)
class Result:
    """What a remote tool answered. `data` is the structured answer (an instance of `into` when given);
    `text` is the text answer, bounded. A text-only service leaves `data` as None."""

    data: Any = None
    text: str | None = None


def read_connections(raw: Mapping[str, Any], *, require_pins: bool = True) -> tuple[Spec, ...]:
    """Check every `[connect.NAME]` table. Each problem names its table, and no value is printed.
    `require_pins=False` is for `vector connect pins`, which is how the missing pins get written."""
    if len(raw) > MAX_CONNECTIONS:
        raise StartupError(f"vector.toml [connect] has more than {MAX_CONNECTIONS} connections")
    specs = []
    for name, table in raw.items():
        where = f"vector.toml [connect.{name}]"
        if not isinstance(table, dict) or not _CONNECTION.fullmatch(str(name)):
            raise StartupError(f"{where}: use a lowercase name such as [connect.weather]")
        allowed = {"kind", "url", "tools", "pins", "timeout", "parallel", "token", "version"}
        if set(table) - allowed:
            raise StartupError(f"{where}: unknown key {min(set(table) - allowed)!r}")
        if table.get("kind") not in KINDS:
            raise StartupError(f'{where}: kind must be "mcp", "a2a" or "utcp"')
        url = table.get("url")
        try:
            parts = checked_url(url, frozenset({_host(url)})) if type(url) is str else None
        except (RemoteError, ValueError):
            parts = None
        if parts is None:
            raise StartupError(f"{where}: url must be an absolute HTTPS URL without credentials")
        tools = table.get("tools")
        if (
            type(tools) is not list
            or not 1 <= len(tools) <= MAX_TOOLS
            or not all(type(t) is str and _REMOTE_TOOL.fullmatch(t) for t in tools)
            or len(set(tools)) != len(tools)
        ):
            raise StartupError(f"{where}: tools must be a list of 1 to {MAX_TOOLS} distinct names (the allow list)")
        pins = table.get("pins", {})
        missing = [t for t in tools if t not in pins] if type(pins) is dict else tools
        if type(pins) is not dict or set(pins) - set(tools) or (require_pins and missing):
            hint = f" Run `vector connect pins {name}` to print them." if missing else ""
            raise StartupError(f"{where}: pins must hold one sha256 digest for each tool in tools.{hint}")
        if not all(type(v) is str and _DIGEST.fullmatch(v) for v in pins.values()):
            raise StartupError(f"{where}: pins: each digest must look like sha256:<64 hex digits>")
        timeout = table.get("timeout", 5)
        if type(timeout) not in (int, float) or not 0 < timeout <= 30:
            raise StartupError(f"{where}: timeout must be more than 0 and at most 30 seconds")
        parallel = table.get("parallel", 4)
        if type(parallel) is not int or not 1 <= parallel <= 16:
            raise StartupError(f"{where}: parallel must be a whole number from 1 to 16")
        token = table.get("token")
        if token is not None and (type(token) is not str or not _SECRET_NAME.fullmatch(token)):
            raise StartupError(f'{where}: token must be the name of a vault secret, such as "WEATHER_TOKEN"')
        version = table.get("version", "auto")
        if version not in ("auto", "1.0", "0.3"):
            raise StartupError(f'{where}: version must be "auto", "1.0" (A2A) or "0.3"')
        specs.append(
            Spec(str(name), table["kind"], url, tuple(tools), dict(pins), float(timeout), parallel, token, version)
        )
    return tuple(specs)


def _host(url: str) -> str:
    from urllib.parse import urlsplit

    try:
        return (urlsplit(url).hostname or "").lower()
    except ValueError:
        return ""


# --- the JSON Schema subset ---------------------------------------------------
# A schema with a keyword outside _SCHEMA_KEYS, a $ref that is not local to "#/$defs/", a $ref chain
# longer than 8, or nesting deeper than 12 is refused when the tool is listed. Nothing is skipped silently.


def _target(root: Mapping, ref: object, hops: int = 0) -> Mapping:
    """The schema a local `#/$defs/NAME` reference points to. Follows `$ref` chains of at most 8 steps."""
    if hops > 8 or type(ref) is not str or not ref.startswith(_REF_PREFIX):
        raise ValueError
    name = ref[len(_REF_PREFIX):]
    defs = root.get("$defs") if type(root) is dict else None
    if type(defs) is not dict or "/" in name or name not in defs:
        raise ValueError
    found = defs[name]
    if type(found) is dict and "$ref" in found:
        return _target(root, found["$ref"], hops + 1)
    return found


def _schema_ok(schema: object, root: object = None, depth: int = 0) -> bool:
    """True when every keyword is known, every $ref is a local #/$defs/ name that exists, and the nesting is bounded."""
    root = schema if root is None else root
    if depth > _SCHEMA_DEPTH or type(schema) is not dict or set(schema) - _SCHEMA_KEYS:
        return False
    if "$ref" in schema:
        try:
            _target(root, schema["$ref"])
        except ValueError:
            return False
    if "type" in schema:
        kinds = schema["type"] if type(schema["type"]) is list else [schema["type"]]
        if not kinds or len(kinds) > 8 or not all(type(k) is str and k in _SCHEMA_TYPES for k in kinds):
            return False
    if "format" in schema and type(schema["format"]) is not str:
        return False
    if "pattern" in schema and (type(schema["pattern"]) is not str or len(schema["pattern"]) > 512):
        return False
    if any(key in schema and not _number(schema[key]) for key in _NUMBER_KEYS):
        return False
    if any(key in schema and (type(schema[key]) is not int or schema[key] < 0) for key in _COUNT_KEYS):
        return False
    if "enum" in schema and (type(schema["enum"]) is not list or len(schema["enum"]) > 256):
        return False
    if "required" in schema and (type(schema["required"]) is not list
                                 or not all(type(r) is str for r in schema["required"])):
        return False
    defs = schema.get("$defs", {})
    props = schema.get("properties", {})
    if type(defs) is not dict or len(defs) > 64 or type(props) is not dict:
        return False
    children = list(defs.values()) + list(props.values())
    if "items" in schema:
        children.append(schema["items"])
    if "anyOf" in schema:
        if type(schema["anyOf"]) is not list or not 1 <= len(schema["anyOf"]) <= 16:
            return False
        children.extend(schema["anyOf"])
    additional = schema.get("additionalProperties")
    if type(additional) is dict:
        children.append(additional)
    elif "additionalProperties" in schema and type(additional) is not bool:
        return False
    return all(_schema_ok(child, root, depth + 1) for child in children)


def _number(value: object) -> bool:
    return type(value) is int or (type(value) is float and math.isfinite(value))


def _matches(kind: str, value: object) -> bool:
    if kind == "integer":
        return type(value) is int
    if kind == "number":
        return _number(value)
    return type(value) is _TYPES[kind]


def _same(left: object, right: object) -> bool:
    return json.dumps(left, sort_keys=True, allow_nan=False) == json.dumps(right, sort_keys=True, allow_nan=False)


def _format_ok(fmt: str, value: str) -> bool:
    if fmt == "uuid":
        return _UUID.fullmatch(value) is not None
    if fmt == "date":
        try:
            return _DATE.fullmatch(value) is not None and date.fromisoformat(value) is not None
        except ValueError:
            return False
    try:  # date-time: an offset is required
        return datetime.fromisoformat(value).tzinfo is not None
    except ValueError:
        return False


def _check(schema: Mapping, value: object, root: Mapping, depth: int = 0, steps: list | None = None) -> None:
    """Raise Invalid unless `value` fits `schema`. Messages name a path only, never the value."""
    steps = [CHECK_STEPS] if steps is None else steps
    steps[0] -= 1
    if depth > _SCHEMA_DEPTH or steps[0] < 0:
        raise Invalid("The value is too complex to check.")
    if "$ref" in schema:
        try:
            target = _target(root, schema["$ref"])
        except ValueError:
            raise Invalid("The schema reference cannot be followed.") from None
        _check(target, value, root, depth + 1, steps)
    if "type" in schema:
        kinds = schema["type"] if type(schema["type"]) is list else [schema["type"]]
        if not any(_matches(kind, value) for kind in kinds):
            raise Invalid("A field has the wrong type.")
    if "const" in schema and not _same(value, schema["const"]):
        raise Invalid("A field is not the fixed value.")
    if "enum" in schema and not any(_same(value, choice) for choice in schema["enum"]):
        raise Invalid("A field is not one of the allowed values.")
    if "anyOf" in schema:
        for option in schema["anyOf"]:
            try:
                _check(option, value, root, depth + 1, steps)
            except Invalid:
                continue
            break
        else:
            raise Invalid("A field matches none of the allowed forms.")
    if type(value) is str:
        if not schema.get("minLength", 0) <= len(value) <= schema.get("maxLength", MAX_STRING):
            raise Invalid("A text field has the wrong length.")
        fmt = schema.get("format")
        if fmt in ("date", "date-time", "uuid") and not _format_ok(fmt, value):
            raise Invalid("A text field has the wrong format.")
    if _number(value):
        if "minimum" in schema and value < schema["minimum"]:
            raise Invalid("A number is below its minimum.")
        if "maximum" in schema and value > schema["maximum"]:
            raise Invalid("A number is above its maximum.")
        if "exclusiveMinimum" in schema and value <= schema["exclusiveMinimum"]:
            raise Invalid("A number is not above its minimum.")
        if "exclusiveMaximum" in schema and value >= schema["exclusiveMaximum"]:
            raise Invalid("A number is not below its maximum.")
    if type(value) is list:
        if not schema.get("minItems", 0) <= len(value) <= schema.get("maxItems", 128):
            raise Invalid("A list field has the wrong length.")
        if "items" in schema:
            for item in value:
                _check(schema["items"], item, root, depth + 1, steps)
    if type(value) is dict:
        props = schema.get("properties", {})
        if set(schema.get("required", ())) - set(value):
            raise Invalid("Send every required field.")
        additional = schema.get("additionalProperties", True)
        extra = [key for key in value if key not in props]
        if extra and additional is False:
            raise Invalid("Remove fields the tool does not declare.")
        for key in extra if type(additional) is dict else ():
            _check(additional, value[key], root, depth + 1, steps)
        for key, child in value.items():
            if key in props:
                _check(props[key], child, root, depth + 1, steps)


def _arguments(arguments: object) -> dict:
    if type(arguments) is not dict:
        raise Invalid("Send the arguments as a JSON object.")
    try:
        size = len(json.dumps(arguments, allow_nan=False, ensure_ascii=False).encode("utf-8"))
    except (ValueError, TypeError, RecursionError):
        raise Invalid("Send finite, bounded arguments.") from None
    if size > MAX_ARGUMENT_BYTES:
        raise Invalid("Keep the arguments within 64 KiB.")
    return dict(arguments)


# --- connections at runtime ---------------------------------------------------


@dataclass(slots=True)
class _Tool:
    remote: str
    description: str  # the whole description, as the pin sees it
    schema: Mapping | None
    handle: Any = None  # UTCP template URL or MCP session used for discovery


class _Link:
    """One connection at runtime: its client, verified tools and its concurrency count."""

    def __init__(self, spec: Spec, token: Secret | None, transport, resolve, allow_private: bool = False):
        self.spec = spec
        self.host = _host(spec.url)
        self.active = 0
        self.pins = MappingProxyType(dict(spec.pins))
        self.handshake: tuple[str, str | None] | None = None  # MCP: (version, session id) of the older path
        self.protocol: str | None = None  # the MCP version in use once a request has been answered
        token_text = token.reveal() if token is not None else None
        if spec.kind == "mcp":
            self.remote = RemoteClient([self.host], timeout=spec.timeout, transport=transport, resolve=resolve,
                                       allow_private=allow_private)
            self.token = token_text
        elif spec.kind == "a2a":
            self.remote = A2AClient(spec.url, [self.host], token=token_text, timeout=spec.timeout,
                                    transport=transport, resolve=resolve, version=spec.version,
                                    allow_private=allow_private)
            self.token = None
        else:
            self.remote = UTCPClient(spec.url, token=token_text, timeout=spec.timeout,
                                     transport=transport, resolve=resolve, allow_private=allow_private)
            self.token = None

    async def listing(self, *, check_pins: bool = True) -> dict[str, _Tool]:
        """Fetch the allowed remote tools and check every pin. Raises Forbidden on a change or a missing pin.
        `check_pins=False` is for `vector connect pins`, which prints the digests."""
        found = await _list(self)
        picked = {}
        for name in self.spec.tools:
            entry = found.get(name)
            if entry is None:
                raise Unavailable(f"The remote service does not offer {self.spec.name}.{name}.")
            if entry.schema is not None and not _schema_ok(entry.schema):
                raise Forbidden(f"{self.spec.name}.{name} has an input schema this client cannot check. Refused.")
            picked[name] = entry
            if not check_pins:
                continue
            pin = self.pins.get(name)
            if pin is None:
                raise Forbidden(f"{self.spec.name}.{name} has no pin. Run `vector connect pins {self.spec.name}`.")
            if pin_of(name, entry.description, entry.schema) != pin:
                raise Forbidden(
                    f"{self.spec.name}.{name} changed on the remote service since it was pinned. "
                    f"Review it, then update its pin (`vector connect pins {self.spec.name}`)."
                )
        return picked


def _message(reply: Reply) -> dict:
    """The one JSON-RPC answer of a reply: JSON or one event stream."""
    if reply.media == "text/event-stream":
        try:
            return _sse(reply.body)
        except ValueError:
            raise RemoteError("The event stream is not valid.") from None
    if reply.media == "application/json":
        return _json(reply.body)
    raise RemoteError("The remote reply is neither JSON nor an event stream.")


class _Legacy(Exception):
    """The server does not take the 2026-07-28 envelope. The caller falls back to the initialize handshake."""


async def _mcp_exchange(link: _Link, method: str, params: dict, headers: dict, *, session) -> Any:
    request_id = uuid.uuid4().hex
    if session is None:
        body = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": {**params, "_meta": _meta()}}
        extra = {**headers, "mcp-protocol-version": _VERSION}
    else:
        body = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
        version, session_id = session
        extra = {**headers, "mcp-protocol-version": version}
        if session_id is not None:
            extra["mcp-session-id"] = session_id
    reply = await link.remote.post_message(link.spec.url, body, token=link.token, headers=extra)
    message = _message(reply)
    if type(message) is not dict:
        raise RemoteError("The reply does not answer this request.")
    error = message.get("error")
    if session is None and type(error) is dict and error.get("code") in _LEGACY_CODES:
        raise _Legacy
    if message.get("id") != request_id or "error" in message:
        raise RemoteError("The reply does not answer this request.")
    return message.get("result")


async def _mcp_listing_page(link: _Link, params: dict) -> tuple[Any, tuple[str, str | None] | None]:
    """Fetch a discovery page and its session, negotiating or refreshing discovery as needed."""
    method = "tools/list"
    headers = {"mcp-method": method}
    used = link.handshake
    if used is None:
        try:
            result = await _mcp_exchange(link, method, params, headers, session=None)
            link.protocol = _VERSION
            return result, None
        except _Legacy:
            pass
        except RemoteStatus as refused:
            if refused.status not in (400, 404, 405):
                raise
    else:
        try:
            return await _mcp_exchange(link, method, params, headers, session=used), used
        except RemoteStatus as refused:
            if refused.status != 404 or used[1] is None:
                raise
    if link.handshake is used:
        await _handshake(link)
    used = link.handshake
    return await _mcp_exchange(link, method, params, headers, session=used), used


async def _handshake(link: _Link) -> None:
    request_id = uuid.uuid4().hex
    body = {"jsonrpc": "2.0", "id": request_id, "method": "initialize", "params": {
        "protocolVersion": HANDSHAKE_VERSION, "capabilities": {},
        "clientInfo": {"name": "Vector2API", "version": "0.3.0"}}}
    reply = await link.remote.post_message(link.spec.url, body, token=link.token, headers={})
    message = _message(reply)
    result = message.get("result") if type(message) is dict else None
    if type(message) is not dict or message.get("id") != request_id or "error" in message or type(result) is not dict:
        raise RemoteError("The initialize answer is not valid.")
    version = result.get("protocolVersion")
    if version not in HANDSHAKE_VERSIONS:
        raise RemoteError("The server speaks no MCP version this client can use.")
    session = reply.headers.get("mcp-session-id")
    if session is not None and not (1 <= len(session) <= 128 and session.isascii() and session.isprintable()):
        raise RemoteError("The session id is not valid.")
    headers = {"mcp-protocol-version": version}
    if session is not None:
        headers["mcp-session-id"] = session
    await link.remote.post_message(link.spec.url, {"jsonrpc": "2.0", "method": "notifications/initialized"},
                                   token=link.token, headers=headers)
    link.handshake = (version, session)
    link.protocol = version


async def _mcp_tools(link: _Link) -> tuple[list, tuple[str, str | None] | None]:
    """Every tools/list page, following nextCursor. Bounded in pages, tools and cursor length."""
    entries: list = []
    cursor = None
    session = None
    seen: set[str] = set()
    for _ in range(MAX_PAGES):
        params = {} if cursor is None else {"cursor": cursor}
        result, used = await _mcp_listing_page(link, params)
        if cursor is not None and used != session:
            raise RemoteError("The MCP session changed while listing tools.")
        session = used
        if type(result) is not dict or type(result.get("tools")) is not list:
            raise RemoteError("no tools")
        entries.extend(result["tools"])
        if len(entries) > MAX_LISTED:
            raise RemoteError("too many tools")
        cursor = result.get("nextCursor")
        if cursor is None:
            return entries, session
        if type(cursor) is not str or not 0 < len(cursor) <= MAX_CURSOR or cursor in seen:
            raise RemoteError("a bad cursor")
        seen.add(cursor)
    raise RemoteError("too many pages")


def _described(value: object) -> str:
    if value is None:
        return ""
    if type(value) is not str or len(value) > MAX_DESCRIPTION:
        raise RemoteError("A remote description is not text, or is too long.")
    return value


async def _list(link: _Link) -> dict[str, _Tool]:
    try:
        if link.spec.kind == "mcp":
            found = {}
            entries, session = await _mcp_tools(link)
            for e in entries:
                if (type(e) is dict and type(e.get("name")) is str and e["name"] in link.spec.tools
                        and type(e.get("inputSchema")) is dict):
                    found[e["name"]] = _Tool(e["name"], _described(e.get("description")), e["inputSchema"], session)
            return found
        if link.spec.kind == "a2a":
            from urllib.parse import urlsplit

            parts = urlsplit(link.spec.url)
            card = await link.remote.card(f"{parts.scheme}://{parts.netloc}")
            if type(card) is not dict:
                raise RemoteError("no card")
            link.remote.adopt(card)  # 1.0 or 0.3, from the card unless the setting says otherwise
            skills = card.get("skills")
            if type(skills) is not list:
                raise RemoteError("no skills")
            return {
                s["id"]: _Tool(s["id"], _described(s.get("description")), None)
                for s in skills
                if type(s) is dict and type(s.get("id")) is str and s["id"] in link.spec.tools
            }
        found = {}
        for item in await link.remote.tools():
            if item["name"] in link.spec.tools:
                found[item["name"]] = _Tool(item["name"], _described(item["description"]),
                                            item["inputSchema"], item["url"])
        return found
    except (RemoteError, KeyError, TypeError, ValueError, RecursionError):
        raise Unavailable(f"The remote service {link.spec.name} could not be listed.") from None


def _meta() -> dict:
    return {
        _META + "protocolVersion": _VERSION,
        _META + "clientInfo": {"name": "Vector2API", "version": "0.3.0"},
        _META + "clientCapabilities": {},
    }


def _json(body: bytes) -> Any:
    try:
        return json.loads(body)
    except (ValueError, TypeError, RecursionError):
        raise RemoteError("The remote reply is not JSON.") from None


def _text(content: object) -> str | None:
    """The text blocks of an MCP answer, joined. Other kinds of block are not read."""
    if content is None:
        return None
    if type(content) is not list or len(content) > 64:
        raise RemoteError("The content list is not valid.")
    parts = [c["text"] for c in content if type(c) is dict and c.get("type") == "text" and type(c.get("text")) is str]
    if not parts:
        return None
    text = "\n".join(parts)
    if len(text) > MAX_TEXT:
        raise RemoteError("The text answer is too long.")
    return text


def _into(into: type, data: object):
    """The framework's type check on a remote answer. A protobuf Value (A2A) sends every number as a double,
    so 21 arrives as 21.0: if the answer does not fit as sent, whole numbers are read as integers and checked again."""
    try:
        return _structured(into, json.dumps(data, allow_nan=False, ensure_ascii=False))
    except (Invalid, ValueError, TypeError, RecursionError):
        pass
    def whole(value):
        if type(value) is float and value.is_integer() and abs(value) < 2**53:
            return int(value)
        if type(value) is dict:
            return {key: whole(child) for key, child in value.items()}
        if type(value) is list:
            return [whole(child) for child in value]
        return value
    return _structured(into, json.dumps(whole(data), allow_nan=False, ensure_ascii=False))


class Connections:
    """The named remote tools of one app. Ask for it by type; it is built from `[connect]`."""

    def __init__(self, specs: Sequence[Spec], *, tokens: Mapping[str, Secret] | None = None,
                 transport=None, resolve=None, _allow_private: bool = False):
        # `transport`, `resolve` and `_allow_private` are test switches (loopback servers in tests/proof).
        # Apps never set them.
        tokens = tokens or {}
        self._links: dict[str, _Link] = {}
        self._remote: dict[str, tuple[str, str]] = {}
        for spec in specs:
            token = None
            if spec.token_name is not None:
                token = tokens.get(spec.token_name)
                if token is None:
                    raise StartupError(
                        f"vector.toml [connect.{spec.name}] names the secret {spec.token_name}, "
                        f"which is not set. Use `vector secrets set {spec.token_name}`"
                    )
            self._links[spec.name] = _Link(spec, token, transport, resolve, _allow_private)
            for tool in spec.tools:
                self._remote[f"{spec.name}.{tool}"] = (spec.name, tool)

    def names(self) -> tuple[str, ...]:
        """Every remote name this app may call, prefixed with its connection."""
        return tuple(self._remote)

    def check_local(self, local: Sequence[str]) -> None:
        """Refuse a local operation that has the name of a remote tool."""
        clash = sorted(set(local) & set(self._remote))
        if clash:
            raise StartupError(f"The local operation {clash[0]} has the name of a remote tool. Rename one of them.")

    def _pins_for(self, names: frozenset[str]) -> dict[str, str | None]:
        accepted = {}
        for name in names:
            connection, tool = self._remote[name]
            accepted[name] = self._links[connection].pins.get(tool)
        return accepted

    async def schemas(self, *, names: frozenset[str] | None = None) -> tuple[dict, ...]:
        """Refresh the pins and return the allowed remote tools in `Tools.schemas()` shape."""
        listed = []
        selected = None if names is None else {self._remote[name][0] for name in names}
        for connection, link in self._links.items():
            if selected is not None and connection not in selected:
                continue
            tools = await link.listing()
            listed.extend(
                {
                    "name": f"{link.spec.name}.{name}",
                    "description": tool.description[:SHOWN_DESCRIPTION],
                    "inputSchema": tool.schema or {"type": "object"},
                }
                for name, tool in tools.items()
                if names is None or f"{connection}.{name}" in names
            )
        return tuple(listed)

    async def digests(self, connection: str) -> dict[str, tuple[str, str]]:
        """For `vector connect pins`: each allowed tool with its whole description and the digest to paste.
        Pins are not checked here, so a missing or old pin does not stop it."""
        link = self._links.get(connection)
        if link is None:
            raise Forbidden("The selected connection is not declared.")
        try:
            found = await link.listing(check_pins=False)
        except (RemoteError, Unavailable) as failed:
            raise Unavailable(str(failed) or f"The remote service {connection} could not be listed.") from None
        return {name: (tool.description, pin_of(name, tool.description, tool.schema)) for name, tool in found.items()}

    def protocol(self, connection: str) -> str | None:
        """The MCP version a connection uses, once it has answered: 2026-07-28 or the handshake version."""
        link = self._links.get(connection)
        return None if link is None else link.protocol

    def invoke_for(self, local: Callable[[str, dict], Awaitable[Any]], *, local_names: Sequence[str] = ()):
        """One `invoke` for `Agent.run`: remote names go to `call`, everything else to `local`. It returns the data, or the text."""
        self.check_local(local_names)

        async def invoke(name: str, arguments: dict) -> Any:
            if name in self._remote:
                connection, tool = self._remote[name]
                answer = await self.call(connection, tool, arguments)
                return answer.data if answer.data is not None else answer.text
            return await local(name, arguments)

        return invoke

    async def call(self, connection: str, tool: str, arguments: dict, *, into: type | None = None) -> Result:
        """Call one allowed tool of one connection. With `into`, `data` is checked against that dataclass
        and becomes an instance of it. Bounded by the agent run and the connection's limits."""
        use(tools=1, in_turn=True)  # counted inside an agent run; an ordinary request has no budget to spend
        link = self._links.get(connection) if type(connection) is str else None
        if link is None or tool not in link.spec.tools:
            raise Forbidden("The selected remote tool is not declared for this app.")
        args = _arguments(arguments)
        if link.active >= link.spec.parallel:
            raise Overloaded("Retry when another call to this remote service completes.")
        link.active += 1
        try:
            async with asyncio.timeout(link.spec.timeout):
                tools = await link.listing()
                schema = tools[tool].schema or {"type": "object", "additionalProperties": True}
                _check(schema, args, schema)
                answer = await self._send(link, tool, tools[tool], args)
        except TimeoutError:
            raise DeadlineExceeded("The remote service did not answer in time.") from None
        finally:
            link.active -= 1
        if into is None:
            return answer
        if answer.data is None:
            raise Unavailable("The remote service sent no structured data for this typed call.")
        try:
            value = _into(into, answer.data)
        except Invalid:
            raise Unavailable("The remote answer does not match the declared type.") from None
        return Result(value, answer.text)

    async def _send(self, link: _Link, tool: str, entry: _Tool, args: dict) -> Result:
        try:
            if link.spec.kind == "mcp":
                result = await _mcp_exchange(link, "tools/call", {"name": tool, "arguments": args},
                                             {"mcp-method": "tools/call", "mcp-name": tool}, session=entry.handle)
                if type(result) is not dict or result.get("isError") is True:
                    raise RemoteError("bad reply")
                data = result.get("structuredContent")
                if data is not None and type(data) is not dict:
                    raise RemoteError("bad structured answer")
                text = _text(result.get("content"))
                if data is None and text is None:
                    raise RemoteError("no answer")
                return Result(data, text)
            if link.spec.kind == "a2a":
                answer = answer_of(await link.remote.send(tool, args))
                if answer["data"] is None and answer["text"] is None:
                    raise RemoteError("no answer")
                return Result(answer["data"], answer["text"])
            raw = await link.remote.call(entry.handle, args)
            if type(raw) is not dict:
                raise RemoteError("bad reply")
            return Result(raw)
        except (RemoteError, _Legacy, KeyError, IndexError, TypeError, AttributeError):
            raise Unavailable("The remote service refused or failed the call.") from None
