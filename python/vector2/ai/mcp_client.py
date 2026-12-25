"""Call explicitly approved, typed, read-only MCP tools over TLS."""

import asyncio
import dataclasses
import json
import re
import socket
import ssl
import uuid
from datetime import datetime
from email.parser import BytesHeaderParser
from types import MappingProxyType

from vector2.devtools.mcp.protocol import _ProtocolError, _finite_float, _json_bytes
from vector2.config.oidc import _chunks, _endpoint
from vector2.config.secret import Secret
from vector2.core.types import _FROM_TEXT, accepts, shape_of
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.web.client import OutboundError, resolve_target

_MAX = 256 * 1024
_VERSION = "2026-07-28"
_META = "io.modelcontextprotocol/"
_NAME = re.compile(r"[A-Za-z0-9_.-]{1,128}\Z")


class MCPCallError(ValueError):
    """A sanitized MCP client failure with an actionable message and code."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def _https(url):
    endpoint = _endpoint(url, "MCP URL")
    if endpoint.query or "?" in url or '"' in url:
        raise ValueError("Configure an absolute HTTPS MCP URL without a query.")
    return endpoint


@dataclasses.dataclass(frozen=True, slots=True, kw_only=True)
class RemoteTool:
    """Declare the local permission and typed contracts for one approved remote query."""

    permission: str
    arguments: type
    output: type


@dataclasses.dataclass(frozen=True, slots=True, kw_only=True)
class RemoteEndpoint:
    """Configure an exact HTTPS destination and its approved tool names."""

    url: str
    tools: dict[str, RemoteTool]
    token: Secret | None = None
    tenant: str | None = None
    ca: str | None = None


class MCPClient:
    """A bounded modern Streamable HTTP client with a local tool allowlist."""

    def __init__(self, endpoints, *, timeout=5, parallel=8, _resolve=None, _allow_private=False):
        # `_resolve` and `_allow_private` are for tests with a local server only. Apps never set them.
        if len(endpoints) > 16 or not 0 < timeout <= 30 or not 1 <= parallel <= 32:
            raise ValueError("Configure at most 16 MCP endpoints with bounded timeout and parallelism.")
        self._endpoints = {}
        self._timeout = timeout
        self._parallel = parallel
        self._active = 0
        self._resolve = _resolve or socket.getaddrinfo
        self._allow_private = _allow_private
        for name, endpoint in endpoints.items():
            address = _https(endpoint.url)
            if len(endpoint.tools) > 32:
                raise ValueError("Configure at most 32 approved queries per MCP endpoint.")
            tools = {}
            for tool, declaration in endpoint.tools.items():
                if not _NAME.fullmatch(tool) or not declaration.permission:
                    raise ValueError("Choose a valid tool name and require an app permission.")
                arguments = shape_of(declaration.arguments, "MCP tool arguments")
                output = shape_of(declaration.output, "MCP structured output")
                if arguments.kind != "object" or output.kind != "object":
                    raise ValueError("Use dataclasses for remote MCP arguments and structured output.")
                _check_shape(arguments)
                _check_shape(output)
                tools[tool] = (declaration.permission, arguments, output)
            token = endpoint.token
            if token is not None and (
                not isinstance(token, Secret) or not re.fullmatch(r"[A-Za-z0-9._~+/-]{1,8190}={0,2}", token.reveal())
                or not isinstance(endpoint.tenant, str) or not endpoint.tenant.strip()
            ):
                raise ValueError("Bind the pre-provisioned MCP access token Secret to one app tenant.")
            self._endpoints[name] = (
                address, MappingProxyType(tools), token, ssl.create_default_context(cafile=endpoint.ca),
                endpoint.tenant,
            )

    async def call(self, endpoint: str, tool: str, arguments: dict):
        """Validate an approved call, invoke exactly one endpoint, and decode its typed result."""
        request = batch.request()
        caller = request.caller if request is not None and not request.public else None
        server = self._endpoints.get(endpoint) if isinstance(endpoint, str) else None
        declared = server[1].get(tool) if server and isinstance(tool, str) else None
        if (declared is None or not isinstance(caller, Caller) or declared[0] not in caller.permissions
                or (server[4] is not None and server[4] != caller.tenant)):
            raise MCPCallError("E_FORBIDDEN", "Use an approved endpoint and tool with the required permission.")
        if self._active >= self._parallel:
            raise MCPCallError("E_OVERLOAD", "Retry when another MCP call completes.")
        _, input_shape, output_shape = declared
        try:
            _typed(input_shape, arguments)
            request_id = uuid.uuid4().hex
            payload = _json_bytes({
                "jsonrpc": "2.0", "method": "tools/call", "id": request_id,
                "params": {"name": tool, "arguments": arguments, "_meta": {
                    _META + "protocolVersion": _VERSION,
                    _META + "clientInfo": {"name": "Vector2API", "version": "0.4.0"},
                    _META + "clientCapabilities": {},
                }},
            })
            if len(payload) > _MAX:
                raise ValueError
        except (ValueError, TypeError, ArithmeticError, RecursionError, _ProtocolError):
            raise MCPCallError("E_VALIDATION", "Match the approved MCP input contract and size limit.") from None
        self._active += 1
        try:
            async with asyncio.timeout(self._timeout):
                answer = await self._request(server, endpoint, tool, payload)
            if (not isinstance(answer, dict) or answer.get("id") != request_id
                    or answer.get("jsonrpc") != "2.0" or "error" in answer or "method" in answer):
                raise ValueError
            result = answer.get("result")
            if (not isinstance(result, dict) or result.get("resultType") != "complete"
                    or result.get("isError", False) is not False):
                raise ValueError
            return _typed(output_shape, result["structuredContent"])
        except TimeoutError:
            raise MCPCallError("E_DEADLINE", "The configured MCP server exceeded its deadline.") from None
        except (OSError, EOFError, ValueError, KeyError, TypeError, ArithmeticError, RecursionError,
                asyncio.LimitOverrunError):
            raise MCPCallError("E_MCP_REPLY", "Check the configured server and the approved response contract.") from None
        finally:
            self._active -= 1

    async def _request(self, server, name, tool, payload):
        address, _, token, tls, _ = server
        # The same address check as RemoteClient: every answer must be public, and the
        # connection goes to the address this lookup checked, never to a later lookup.
        try:
            checked = await asyncio.to_thread(resolve_target, address.geturl(),
                                              allow_private=self._allow_private, resolve=self._resolve)
        except OutboundError:
            raise ValueError from None
        family = socket.AF_INET6 if ":" in checked.ip else socket.AF_INET
        reader, writer = await asyncio.open_connection(
            checked.ip, address.port or 443, family=family, flags=socket.AI_NUMERICHOST,
            ssl=tls, server_hostname=address.hostname, limit=16384,
        )
        try:
            auth = f"Authorization: Bearer {token.reveal()}\r\n" if token is not None else ""
            header = (
                f"POST {address.path or '/'} HTTP/1.1\r\nHost: {address.netloc}\r\n"
                f"Content-Type: application/json\r\nContent-Length: {len(payload)}\r\n"
                f"Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: {_VERSION}\r\n"
                f"Mcp-Method: tools/call\r\nMcp-Name: {tool}\r\n"
                f"{auth}Connection: close\r\n\r\n"
            )
            writer.write(header.encode("ascii") + payload)
            await writer.drain()
            media, body = await _response(reader)
            return _sse(body) if media == "text/event-stream" else _parse(body)
        finally:
            writer.transport.abort()


def _check_shape(shape):
    if shape.kind == "secret":
        raise ValueError("Exclude Secret fields from MCP contracts.")
    if shape.item:
        _check_shape(shape.item)
    for field in shape.fields:
        _check_shape(field.shape)


def _typed(shape, value):
    if value is None and shape.nullable:
        return None
    if shape.kind == "object" and type(value) is dict:
        fields = {field.name: field for field in shape.fields}
        if value.keys() - fields.keys() or any(f.required and f.name not in value for f in shape.fields):
            raise ValueError
        return shape.build(**{name: _typed(fields[name].shape, child) for name, child in value.items()})
    if shape.kind == "list" and type(value) is list and shape.min <= len(value) <= shape.max:
        return [_typed(shape.item, child) for child in value]
    for kind, parse in _FROM_TEXT.values():
        if shape.kind == kind:
            if type(value) is not str or len(value) > 1024:
                raise ValueError
            value = parse(value)
            if kind == "decimal" and not value.is_finite():
                raise ValueError
            if kind == "datetime" and (not isinstance(value, datetime) or value.utcoffset() is None):
                raise ValueError
            break
    if shape.kind == "choice":
        for wire, choice in shape.build.items():
            if type(wire) is type(value) and wire == value:
                return choice
        raise ValueError
    if not accepts(shape, value):
        raise ValueError
    return value


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError
        result[key] = value
    return result


def _parse(body):
    return json.loads(body.decode("utf-8"), parse_float=_finite_float,
                      parse_constant=_finite_float, object_pairs_hook=_unique_object)


async def _response(reader):
    status, _, raw = (await reader.readuntil(b"\r\n\r\n")).partition(b"\r\n")
    if not re.fullmatch(rb"HTTP/1\.[01] 200(?: [^\r\n]*)?", status):
        raise ValueError
    headers = BytesHeaderParser().parsebytes(raw)
    media = headers.get_all("content-type", [])
    encodings = headers.get_all("transfer-encoding", [])
    lengths = headers.get_all("content-length", [])
    if (headers.defects or len(media) != 1 or len(lengths) > 1
            or headers.get_all("content-encoding")
            or headers.get_all("mcp-session-id")):
        raise ValueError
    media = media[0].split(";", 1)[0].strip().lower()
    if media not in {"application/json", "text/event-stream"}:
        raise ValueError
    if encodings:
        if lengths or [value.strip().lower() for value in encodings] != ["chunked"]:
            raise ValueError
        body = await _chunks(reader)
    elif lengths:
        if not re.fullmatch(r"[0-9]{1,10}", lengths[0].strip()) or int(lengths[0]) > _MAX:
            raise ValueError
        body = await reader.readexactly(int(lengths[0]))
    else:
        collected = bytearray()
        while chunk := await reader.read(min(8192, _MAX + 1 - len(collected))):
            collected.extend(chunk)
            if len(collected) > _MAX:
                raise ValueError
        body = bytes(collected)
    return media, body


MAX_EVENTS = 64


def _sse(body, limit=MAX_EVENTS):
    """The one response of a text/event-stream answer. Notifications are ignored, a server
    request (a message with both an id and a method) is refused, and more than `limit` events fail."""
    answer = None
    data = []
    events = 0
    for line in body.replace(b"\r\n", b"\n").replace(b"\r", b"\n").split(b"\n"):
        if line.startswith(b"data:"):
            data.append(line[5:].removeprefix(b" "))
        elif not line and data:
            events += 1
            if events > limit:
                raise ValueError
            message = _parse(b"\n".join(data))
            data.clear()
            if not isinstance(message, dict) or message.get("jsonrpc") != "2.0" or answer is not None:
                raise ValueError
            if "id" in message and "method" in message:
                raise ValueError  # a request from the server: this client answers none
            if "id" in message:
                answer = message
            elif not isinstance(message.get("method"), str) or not message["method"].startswith("notifications/"):
                raise ValueError
    if data or answer is None:
        raise ValueError
    return answer
