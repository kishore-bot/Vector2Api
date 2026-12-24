"""Named connections to remote AI services, declared in `vector.toml`, used through one typed field.

    [connect.weather]
    kind = "mcp"                          # "mcp", "a2a" or "utcp"
    url = "https://weather.example/mcp"   # HTTPS only; the host is the only host it may reach
    tools = ["forecast"]                  # explicit allow list, required
    pins = { forecast = "sha256:..." }    # one digest per allowed tool, see `pin_of`
    timeout = 5                           # seconds, up to 30
    parallel = 4                          # calls in flight at once, up to 16
    token = "WEATHER_TOKEN"               # the NAME of a vault secret, never the value

The app asks for `connect: Inject[Connections]` and calls `await self.connect.call("weather", "forecast", {...})`.
Remote tools are named `weather.forecast`, so a remote name can never shadow a local operation.
`Connections.invoke_for(local)` gives an `@agent` one `invoke` for local and remote tools.

Nothing is sent at startup. The first use of a connection lists its tools and checks every pin;
a tool whose description or input schema changed since it was pinned is refused (tool poisoning).

Rules: the caller's own token is never sent (only the connection's vault token is); the caller is
never read from remote data; remote descriptions and results are untrusted and checked against a
small schema subset; no call is retried; errors never contain arguments, results or tokens.
"""

import asyncio
import json
import math
import re
import uuid
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from hashlib import sha256
from time import monotonic
from typing import Any

from vector2.ai.gateway import caller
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
from vector2.protocols.a2a import A2AClient
from vector2.protocols.remote import RemoteClient, RemoteError, checked_url
from vector2.protocols.utcp import UTCPClient

KINDS = frozenset({"mcp", "a2a", "utcp"})
MAX_CONNECTIONS = 16
MAX_TOOLS = 32
MAX_ARGUMENT_BYTES = 65536
MAX_STRING = 4096
REFRESH_SECONDS = 300.0
_CONNECTION = re.compile(r"[a-z][a-z0-9_]{0,31}\Z")
_REMOTE_TOOL = re.compile(r"[A-Za-z][A-Za-z0-9_.-]{0,63}\Z")
_SECRET_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,63}\Z")
_DIGEST = re.compile(r"sha256:[0-9a-f]{64}\Z")
_SCHEMA_KEYS = frozenset(
    {
        "type",
        "properties",
        "required",
        "additionalProperties",
        "items",
        "enum",
        "maxLength",
        "maxItems",
        "description",
        "title",
        "default",
    }
)
_TYPES = {
    "object": dict,
    "array": list,
    "string": str,
    "boolean": bool,
    "null": type(None),
}


def pin_of(name: str, description: str, input_schema: Mapping | None = None) -> str:
    """The digest to write in `pins` for one tool. Run it on the tool listing you reviewed."""
    text = json.dumps(
        {"name": name, "description": description, "inputSchema": input_schema},
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
        allow_nan=False,
    )
    return "sha256:" + sha256(text.encode("utf-8")).hexdigest()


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
    version: str = "1.0"


def read_connections(raw: Mapping[str, Any]) -> tuple[Spec, ...]:
    """Check every `[connect.NAME]` table. Each problem names its table, and no value is printed."""
    if len(raw) > MAX_CONNECTIONS:
        raise StartupError(
            f"vector.toml [connect] has more than {MAX_CONNECTIONS} connections"
        )
    specs = []
    for name, table in raw.items():
        where = f"vector.toml [connect.{name}]"
        if not isinstance(table, dict) or not _CONNECTION.fullmatch(str(name)):
            raise StartupError(
                f"{where}: use a lowercase name such as [connect.weather]"
            )
        allowed = {"kind", "url", "tools", "pins", "timeout", "parallel", "token", "version"}
        if set(table) - allowed:
            raise StartupError(f"{where}: unknown key {min(set(table) - allowed)!r}")
        if table.get("kind") not in KINDS:
            raise StartupError(f'{where}: kind must be "mcp", "a2a" or "utcp"')
        url = table.get("url")
        try:
            parts = (
                checked_url(url, frozenset({_host(url)})) if type(url) is str else None
            )
        except RemoteError, ValueError:
            parts = None
        if parts is None:
            raise StartupError(
                f"{where}: url must be an absolute HTTPS URL without credentials"
            )
        tools = table.get("tools")
        if (
            type(tools) is not list
            or not 1 <= len(tools) <= MAX_TOOLS
            or not all(type(t) is str and _REMOTE_TOOL.fullmatch(t) for t in tools)
            or len(set(tools)) != len(tools)
        ):
            raise StartupError(
                f"{where}: tools must be a list of 1 to {MAX_TOOLS} distinct names (the allow list)"
            )
        pins = table.get("pins", {})
        if (
            type(pins) is not dict
            or any(t not in pins for t in tools)
            or set(pins) - set(tools)
        ):
            raise StartupError(
                f"{where}: pins must hold one sha256 digest for each tool in tools"
            )
        if not all(type(v) is str and _DIGEST.fullmatch(v) for v in pins.values()):
            raise StartupError(
                f"{where}: pins: each digest must look like sha256:<64 hex digits>"
            )
        timeout = table.get("timeout", 5)
        if type(timeout) not in (int, float) or not 0 < timeout <= 30:
            raise StartupError(
                f"{where}: timeout must be more than 0 and at most 30 seconds"
            )
        parallel = table.get("parallel", 4)
        if type(parallel) is not int or not 1 <= parallel <= 16:
            raise StartupError(f"{where}: parallel must be a whole number from 1 to 16")
        token = table.get("token")
        if token is not None and (
            type(token) is not str or not _SECRET_NAME.fullmatch(token)
        ):
            raise StartupError(
                f'{where}: token must be the name of a vault secret, such as "WEATHER_TOKEN"'
            )
        version = table.get("version", "1.0")
        if version not in ("1.0", "0.3"):
            raise StartupError(f'{where}: version must be "1.0" (A2A) or "0.3"')
        specs.append(
            Spec(
                str(name),
                table["kind"],
                url,
                tuple(tools),
                dict(pins),
                float(timeout),
                parallel,
                token,
                version,
            )
        )
    return tuple(specs)


def _host(url: str) -> str:
    from urllib.parse import urlsplit

    try:
        return (urlsplit(url).hostname or "").lower()
    except ValueError:
        return ""


# A small JSON Schema subset. A pinned schema with any other keyword is refused, so nothing is skipped silently.
def _schema_ok(schema: object, depth: int = 0) -> bool:
    if depth > 8 or type(schema) is not dict or set(schema) - _SCHEMA_KEYS:
        return False
    if (
        "type" in schema
        and schema["type"] not in _TYPES
        and schema["type"] != "integer"
        and schema["type"] != "number"
    ):
        return False
    if type(schema.get("properties", {})) is not dict:
        return False
    children = list(schema.get("properties", {}).values())
    if "items" in schema:
        children.append(schema["items"])
    return all(_schema_ok(child, depth + 1) for child in children)


def _matches(kind: str, value: object) -> bool:
    if kind == "integer":
        return type(value) is int
    if kind == "number":
        return type(value) is int or (type(value) is float and math.isfinite(value))
    return type(value) is _TYPES[kind]


def _check(schema: Mapping, value: object, depth: int = 0) -> None:
    """Raise Invalid unless `value` fits `schema`. Messages name a path only, never the value."""
    if depth > 8:
        raise Invalid("The value is nested too deeply.")
    kind = schema.get("type")
    if kind is not None and not _matches(kind, value):
        raise Invalid(f"A field has the wrong type; it needs {kind}.")
    if "enum" in schema and value not in schema["enum"]:
        raise Invalid("A field is not one of the allowed values.")
    if type(value) is str and len(value) > schema.get("maxLength", MAX_STRING):
        raise Invalid("A text field is too long.")
    if type(value) is list:
        if len(value) > schema.get("maxItems", 128):
            raise Invalid("A list field is too long.")
        if "items" in schema:
            for item in value:
                _check(schema["items"], item, depth + 1)
    if type(value) is dict:
        props = schema.get("properties", {})
        if schema.get("additionalProperties") is False and set(value) - set(props):
            raise Invalid("Remove fields the tool does not declare.")
        if set(schema.get("required", ())) - set(value):
            raise Invalid("Send every required field.")
        for key, child in value.items():
            if key in props:
                _check(props[key], child, depth + 1)


def _arguments(arguments: object) -> dict:
    if type(arguments) is not dict:
        raise Invalid("Send the arguments as a JSON object.")
    try:
        size = len(
            json.dumps(arguments, allow_nan=False, ensure_ascii=False).encode("utf-8")
        )
    except ValueError, TypeError, RecursionError:
        raise Invalid("Send finite, bounded arguments.") from None
    if size > MAX_ARGUMENT_BYTES:
        raise Invalid("Keep the arguments within 64 KiB.")
    return dict(arguments)


@dataclass(slots=True)
class _Tool:
    remote: str
    description: str
    schema: Mapping
    handle: Any = None  # UTCP: the template URL


class _Link:
    """One connection at runtime: its client, verified tools and its concurrency count."""

    def __init__(self, spec: Spec, token: Secret | None, transport, resolve):
        self.spec = spec
        self.host = _host(spec.url)
        self.active = 0
        self.checked_at = None
        self.tools: dict[str, _Tool] = {}
        token_text = token.reveal() if token is not None else None
        if spec.kind == "mcp":
            self.remote = RemoteClient(
                [self.host], timeout=spec.timeout, transport=transport, resolve=resolve
            )
            self.token = token_text
        elif spec.kind == "a2a":
            self.remote = A2AClient(
                spec.url,
                [self.host],
                token=token_text,
                timeout=spec.timeout,
                transport=transport,
                resolve=resolve,
                version=spec.version,
            )
            self.token = None
        else:
            self.remote = UTCPClient(
                spec.url,
                token=token_text,
                timeout=spec.timeout,
                transport=transport,
                resolve=resolve,
            )
            self.token = None

    async def listing(self) -> dict[str, _Tool]:
        """Fetch the remote tools that are allowed, then check every pin. Raises Forbidden on a change."""
        found = await _list(self)
        for name in self.spec.tools:
            entry = found.get(name)
            if entry is None:
                raise Unavailable(
                    f"The remote service does not offer {self.spec.name}.{name}."
                )
            if entry.schema is not None and not _schema_ok(entry.schema):
                raise Forbidden(
                    f"{self.spec.name}.{name} has an input schema this client cannot check. Refused."
                )
            if pin_of(name, entry.description, entry.schema) != self.spec.pins[name]:
                raise Forbidden(
                    f"{self.spec.name}.{name} changed on the remote service since it was pinned. "
                    "Review it, then update its pin in vector.toml."
                )
        self.tools = {name: found[name] for name in self.spec.tools}
        self.checked_at = monotonic()
        return self.tools


async def _mcp_post(link: _Link, method: str, params: dict, headers: dict) -> dict:
    """One MCP request. The answer is JSON or one event stream, and it must carry our request id."""
    request_id = uuid.uuid4().hex
    body = {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": method,
        "params": {**params, "_meta": _meta()},
    }
    media, raw = await link.remote.post_message(
        link.spec.url,
        body,
        token=link.token,
        headers={**headers, "mcp-protocol-version": _VERSION},
    )
    if media == "text/event-stream":
        try:
            reply = _sse(raw)
        except ValueError:
            raise RemoteError("The event stream is not valid.") from None
    elif media == "application/json":
        reply = _json(raw)
    else:
        raise RemoteError("The remote reply is neither JSON nor an event stream.")
    if type(reply) is not dict or reply.get("id") != request_id or "error" in reply:
        raise RemoteError("The reply does not answer this request.")
    return reply.get("result")


async def _list(link: _Link) -> dict[str, _Tool]:
    try:
        if link.spec.kind == "mcp":
            result = await _mcp_post(
                link,
                "tools/list",
                {},
                {"mcp-method": "tools/list"},
            )
            entries = result.get("tools") if type(result) is dict else None
            if type(entries) is not list:
                raise RemoteError("no tools")
            return {
                e["name"]: _Tool(
                    e["name"],
                    str(e.get("description", ""))[:1024],
                    e.get("inputSchema"),
                )
                for e in entries
                if type(e) is dict
                and type(e.get("name")) is str
                and type(e.get("inputSchema")) is dict
                and e["name"] in link.spec.tools
            }
        if link.spec.kind == "a2a":
            from urllib.parse import urlsplit

            parts = urlsplit(link.spec.url)
            card = await link.remote.card(f"{parts.scheme}://{parts.netloc}")
            skills = card.get("skills") if type(card) is dict else None
            if type(skills) is not list:
                raise RemoteError("no skills")
            return {
                s["id"]: _Tool(s["id"], str(s.get("description", ""))[:1024], None)
                for s in skills
                if type(s) is dict
                and type(s.get("id")) is str
                and s["id"] in link.spec.tools
            }
        found = {}
        for item in await link.remote.tools():
            if item["name"] in link.spec.tools:
                found[item["name"]] = _Tool(
                    item["name"], item["description"], item["inputSchema"], item["url"]
                )
        return found
    except RemoteError, KeyError, TypeError, ValueError, RecursionError:
        raise Unavailable(
            f"The remote service {link.spec.name} could not be listed."
        ) from None


def _meta() -> dict:
    return {
        _META + "protocolVersion": _VERSION,
        _META + "clientInfo": {"name": "Vector2API", "version": "0.2.0"},
        _META + "clientCapabilities": {},
    }


def _json(body: bytes) -> Any:
    try:
        return json.loads(body)
    except ValueError, TypeError, RecursionError:
        raise RemoteError("The remote reply is not JSON.") from None


class Connections:
    """The named remote tools of one app. Ask for it by type; it is built from `[connect]`."""

    def __init__(
        self,
        specs: Sequence[Spec],
        *,
        tokens: Mapping[str, Secret] | None = None,
        transport=None,
        resolve=None,
    ):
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
            self._links[spec.name] = _Link(spec, token, transport, resolve)
            for tool in spec.tools:
                self._remote[f"{spec.name}.{tool}"] = (spec.name, tool)

    def names(self) -> tuple[str, ...]:
        """Every remote name this app may call, prefixed with its connection."""
        return tuple(self._remote)

    def check_local(self, local: Sequence[str]) -> None:
        """Refuse a local operation that has the name of a remote tool."""
        clash = sorted(set(local) & set(self._remote))
        if clash:
            raise StartupError(
                f"The local operation {clash[0]} has the name of a remote tool. Rename one of them."
            )

    async def schemas(self) -> tuple[dict, ...]:
        """The allowed remote tools as {name, description, inputSchema}, the shape of `Tools.schemas()`."""
        listed = []
        for link in self._links.values():
            tools = await self._verified(link)
            listed.extend(
                {
                    "name": f"{link.spec.name}.{name}",
                    "description": tool.description,
                    "inputSchema": tool.schema or {"type": "object"},
                }
                for name, tool in tools.items()
            )
        return tuple(listed)

    def invoke_for(
        self,
        local: Callable[[str, dict], Awaitable[Any]],
        *,
        local_names: Sequence[str] = (),
    ):
        """One `invoke` for `Agent.run`: remote names go to `call`, everything else to `local`."""
        self.check_local(local_names)

        async def invoke(name: str, arguments: dict) -> Any:
            if name in self._remote:
                connection, tool = self._remote[name]
                return await self.call(connection, tool, arguments)
            return await local(name, arguments)

        return invoke

    async def call(self, connection: str, tool: str, arguments: dict) -> Any:
        """Call one allowed tool of one connection. Bounded by the agent run and the connection's limits."""
        caller()  # remote calls need an authenticated user; the caller is not sent
        use(tools=1, required=True, in_turn=True)
        link = self._links.get(connection) if type(connection) is str else None
        if link is None or tool not in link.spec.tools:
            raise Forbidden("The selected remote tool is not declared for this app.")
        args = _arguments(arguments)
        if link.active >= link.spec.parallel:
            raise Overloaded(
                "Retry when another call to this remote service completes."
            )
        link.active += 1
        try:
            async with asyncio.timeout(link.spec.timeout):
                tools = await self._verified(link)
                entry = tools[tool]
                _check(
                    entry.schema or {"type": "object", "additionalProperties": True},
                    args,
                )
                return await self._send(link, tool, entry, args)
        except TimeoutError:
            raise DeadlineExceeded(
                "The remote service did not answer in time."
            ) from None
        finally:
            link.active -= 1

    async def _verified(self, link: _Link) -> dict[str, _Tool]:
        fresh = (
            link.checked_at is not None
            and monotonic() - link.checked_at < REFRESH_SECONDS
        )
        return link.tools if fresh else await link.listing()

    async def _send(self, link: _Link, tool: str, entry: _Tool, args: dict) -> Any:
        try:
            if link.spec.kind == "mcp":
                result = await _mcp_post(
                    link,
                    "tools/call",
                    {"name": tool, "arguments": args},
                    {"mcp-method": "tools/call", "mcp-name": tool},
                )
                if (
                    type(result) is not dict
                    or result.get("isError") is True
                    or type(result.get("structuredContent")) is not dict
                ):
                    raise RemoteError("bad reply")
                return result["structuredContent"]
            if link.spec.kind == "a2a":
                task = await link.remote.send(tool, args)
                state = task.get("status", {}).get("state")
                if state not in ("completed", "TASK_STATE_COMPLETED") or not task.get(
                    "artifacts"
                ):
                    raise RemoteError("not completed")
                return task["artifacts"][0]["parts"][0]["data"]
            return await link.remote.call(entry.handle, args)
        except RemoteError, KeyError, IndexError, TypeError, AttributeError:
            raise Unavailable(
                "The remote service refused or failed the call."
            ) from None
