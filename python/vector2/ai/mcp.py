"""Opt-in MCP 2026-07-28 Streamable HTTP resource server."""

import asyncio
import base64
import contextlib
import re

from vector2.devtools.guard.policy import Policy
from vector2.devtools.guard.guard import Guard
from vector2.devtools.mcp.operations import AppTools
from vector2.devtools.mcp.protocol import _MAX_REQUEST, _ProtocolError, _Session, _error, _json_bytes
from vector2.config.oidc import provider
from vector2.core.errors import StartupError
from vector2.core.unit import READ_METHODS, Caller
from vector2.ai.mcp_client import MCPClient, RemoteEndpoint, RemoteTool, _https, _parse

__all__ = ["MCPClient", "MCPServer", "RemoteEndpoint", "RemoteTool"]

VERSION = "2026-07-28"
META = "io.modelcontextprotocol/"
_NAMED = {"tools/call": "name", "prompts/get": "name", "resources/read": "uri"}
_CACHEABLE = {"tools/list", "resources/list", "resources/templates/list", "resources/read", "prompts/list"}
_TOOL_NAME = re.compile(r"[A-Za-z0-9_.-]{1,128}\Z")
_BEARER = re.compile(rb"(?i:Bearer) ([A-Za-z0-9._~+/-]+={0,2})\Z")


def _decode_name(header):
    if header.startswith(b"=?base64?") and header.endswith(b"?="):
        return base64.b64decode(header[9:-2], validate=True).decode("utf-8")
    return header.decode("ascii")


class _Modern(_Session):
    def __init__(self, server, caller, token):
        tools = AppTools(server.app, server.selected, url=server.local_url,
                         ca=server.ca, token=token, level="execute")
        allowed = {name for name, operation in server.selected.items() if operation.allow in caller.permissions}
        tools.tools[:] = [tool for tool in tools.tools if tool["name"].removeprefix("app.") in allowed]
        self.allowed = {"app." + name for name in allowed}
        super().__init__([], lambda *_: {}, lambda *_: None, Policy(level="execute"), server.guard, tools)
        self.ready = True
        self.protocol_version = "2025-11-25"  # Shared tool response format includes structuredContent.
        self.resources = {uri: uri for uri in server.resources}
        self.resource = server.resources.__getitem__
        self.prompts = server.prompts

    def dispatch(self, method, params):
        if method == "server/discover":
            return {
                "resultType": "complete",
                "supportedVersions": [VERSION],
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "_meta": {META + "serverInfo": {"name": "Vector2API", "version": "0.4.0"}},
                "ttlMs": 0,
                "cacheScope": "private",
            }
        if method in {"initialize", "ping"}:
            raise _ProtocolError(-32601, "Use server/discover with MCP 2026-07-28.")
        result = super().dispatch(method, params)
        result["resultType"] = "complete"
        if method in _CACHEABLE:
            result.update(ttlMs=0, cacheScope="private")
        return result

    def _call_app(self, name, arguments):
        if name not in self.allowed:
            self.guard.operation_access(False)
            return {"content": [{"type": "text", "text": "Permission required."}], "isError": True}
        return super()._call_app(name, arguments)


class MCPServer:
    """Serve explicit read-only app operations and static templates as an ASGI application."""

    def __init__(self, app, *, resource, permission, operations, local_url, ca=None,
                 origins=(), resources=None, prompts=None, parallel=16,
                 tenant_parallel=4, caller_parallel=2, deadline=10):
        endpoint = _https(resource)
        self.path = endpoint.path or "/"
        self.metadata_path = "/.well-known/oauth-protected-resource" + self.path.rstrip("/")
        auth = app._config.auth
        if auth is None or auth.audience != resource:
            raise StartupError("Configure [auth].audience as the MCP resource URL.")
        if not isinstance(permission, str) or not re.fullmatch(r"[\x21\x23-\x5b\x5d-\x7e]{1,100}", permission):
            raise StartupError("Choose a valid MCP access scope for the authenticated caller.")
        self.permission = permission
        self.resource = resource
        self.app = app
        self.host = endpoint.netloc.lower().encode("ascii")
        self.local_url = local_url
        self.ca = ca
        self.origins = frozenset(origin.encode("ascii") for origin in origins)
        if (len(self.origins) > 16 or not 1 <= caller_parallel <= tenant_parallel <= parallel <= 128
                or not 0 < deadline <= 60):
            raise StartupError("Set bounded MCP origins, request limits and deadline.")
        self.parallel = parallel
        self.tenant_parallel = tenant_parallel
        self.caller_parallel = caller_parallel
        self.deadline = deadline
        declared = {operation.name: operation for operation in app._operations}
        operations = tuple(operations)
        if len(operations) > 32 or len(set(operations)) != len(operations):
            raise StartupError("Choose at most 32 distinct MCP query operations.")
        self.selected = {}
        for name in operations:
            item = declared.get(name)
            if item is None or (item.method not in READ_METHODS and not item.mcp_read) or item.streams or item.public or not item.allow:
                raise StartupError("Select authenticated unary queries with explicit permissions for MCP.")
            self.selected[name] = item
        AppTools(app, operations, url=local_url, ca=ca, token="startup-check", level="execute")
        self.resources = _templates(resources, "vector://")
        self.prompts = _templates(prompts, "")
        self.guard = Guard(app._config.folder.absolute(), Policy(level="execute"))
        self._verifier = None
        self._active = 0
        self._tenants = {}
        self._callers = {}
        self._challenge = (
            f'Bearer resource_metadata="{endpoint.scheme}://{endpoint.netloc}{self.metadata_path}", '
            f'scope="{permission}"'
        ).encode("ascii")
        self._metadata = _json_bytes({
            "resource": resource, "authorization_servers": [auth.issuer],
            "bearer_methods_supported": ["header"], "scopes_supported": [permission],
        })

    @contextlib.asynccontextmanager
    async def running(self):
        """Activate the P24 issuer verifier for this application lifecycle."""
        if self._verifier is not None:
            raise RuntimeError("Start one MCP resource server per application lifecycle.")
        async with provider(self.app._config) as verifier:
            self._verifier = verifier
            try:
                yield self
            finally:
                self._verifier = None

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            raise ValueError("Serve MCP as HTTP and manage startup with MCPServer.running().")
        headers = scope["headers"]
        if sum(len(key) + len(value) for key, value in headers) > 16384:
            await _reply(send, 431)
            return
        by_name = {}
        for key, value in headers:
            by_name.setdefault(key.lower(), []).append(value)
        origin = by_name.get(b"origin", [])
        if (len(origin) > 1 or (origin and origin[0] not in self.origins)
                or [value.lower() for value in by_name.get(b"host", [])] != [self.host]):
            await _reply(send, 403)
        elif scope["path"] == self.metadata_path and scope["method"] == "GET":
            await _reply(send, 200, self._metadata)
        elif scope["path"] != self.path:
            await _reply(send, 404)
        elif scope["method"] != "POST":
            await _reply(send, 405, headers=[(b"allow", b"POST")])
        elif self._verifier is None or self._active >= self.parallel:
            await _reply(send, 503)
        else:
            self._active += 1
            started = False

            async def reply(event):
                nonlocal started
                if event["type"] == "http.response.start":
                    started = True
                await send(event)

            try:
                async with asyncio.timeout(self.deadline):
                    await self._post(by_name, receive, reply)
            except TimeoutError:
                if not started:
                    await _reply(send, 504)
            finally:
                # _post transfers a slot to its worker until blocking local dispatch exits.
                self._active -= 1

    async def _post(self, headers, receive, send):
        auth = headers.get(b"authorization", [])
        match = _BEARER.fullmatch(auth[0]) if len(auth) == 1 and len(auth[0]) <= 8192 else None
        identity = self._verifier.authenticate(match[1]) if match else None
        if identity is None:
            return await _reply(send, 401, headers=[(b"www-authenticate", self._challenge)])
        caller = Caller(identity[0], identity[1], tuple(identity[2]))
        if (policy := self.app._graph.policy) is not None:
            caller = policy.access._caller(caller)
            if caller is None:
                return await _reply(send, 503)
        if self.permission not in caller.permissions:
            return await _reply(send, 403, headers=[
                (b"www-authenticate", self._challenge + b', error="insufficient_scope"')])
        if [part.split(b";", 1)[0].strip().lower() for part in headers.get(b"content-type", [])] != [b"application/json"]:
            return await _reply(send, 415)
        accept = {part.split(b";", 1)[0].strip().lower()
                  for value in headers.get(b"accept", []) for part in value.split(b",")}
        if not {b"application/json", b"text/event-stream"} <= accept:
            return await _reply(send, 406)
        key = (caller.tenant, caller.user_id)
        if (self._tenants.get(caller.tenant, 0) >= self.tenant_parallel
                or self._callers.get(key, 0) >= self.caller_parallel):
            return await _reply(send, 429)
        self._tenants[caller.tenant] = self._tenants.get(caller.tenant, 0) + 1
        self._callers[key] = self._callers.get(key, 0) + 1
        task = None
        try:
            body = bytearray()
            while True:
                event = await receive()
                if event["type"] == "http.disconnect":
                    return None
                chunk = event.get("body", b"")
                if len(body) + len(chunk) > _MAX_REQUEST:
                    return await _reply(send, 413)
                body.extend(chunk)
                if not event.get("more_body", False):
                    break
            try:
                message = _parse(body)
            except (ValueError, RecursionError):
                return await _reply(send, 400, _json_bytes(_error(-32700, "Send one UTF-8 JSON message.")))
            error = _validate(headers, message)
            if error:
                return await _reply(send, 400, _json_bytes(error))
            task = asyncio.create_task(asyncio.to_thread(
                self._dispatch, caller, match[1].decode("ascii"), message))
            status, answer = await asyncio.shield(task)
            await _reply(send, status, answer)
        finally:
            if task is not None and not task.done():
                # Keep the global and keyed slot reserved even when the request times out.
                self._active += 1
                def settle(finished):
                    self._active -= 1
                    self._release(caller.tenant, key)
                    if not finished.cancelled():
                        finished.exception()
                task.add_done_callback(settle)
            else:
                self._release(caller.tenant, key)

    def _dispatch(self, caller, token, message):
        try:
            body = _Modern(self, caller, token).request(message)
            if body is None:
                return 202, b""
            error = _parse(body).get("error")
            if error:
                return (404 if error["code"] == -32601 else 400), body
            return 200, body
        except (ValueError, RecursionError, _ProtocolError):
            return 500, _json_bytes(_error(-32603, "MCP request failed. Check the app."))

    def _release(self, tenant, caller):
        for counters, key in ((self._tenants, tenant), (self._callers, caller)):
            counters[key] -= 1
            if not counters[key]:
                del counters[key]


def _templates(values, prefix):
    values = dict(values or {})
    if len(values) > 32 or any(
        not isinstance(name, str) or not name.startswith(prefix)
        or not _TOOL_NAME.fullmatch(name[len(prefix):]) or not isinstance(value, str)
        or len(value.encode("utf-8")) > 8192 for name, value in values.items()
    ):
        raise StartupError("Declare up to 32 named static MCP templates with at most 8192 UTF-8 bytes each.")
    return values


def _validate(headers, message):
    if (not isinstance(message, dict) or message.get("jsonrpc") != "2.0"
            or not isinstance(message.get("method"), str) or not message["method"]
            or "result" in message or "error" in message
            or ("id" in message and (type(message["id"]) not in (int, str)
                                     or len(str(message["id"])) > 1024))):
        return _error(-32600, "Send a single JSON-RPC 2.0 request.")
    rpc_id = message.get("id")
    method = message["method"]
    params = message.get("params")
    meta = params.get("_meta") if isinstance(params, dict) else None
    version = meta.get(META + "protocolVersion") if isinstance(meta, dict) else None
    try:
        valid = (isinstance(version, str)
                 and headers.get(b"mcp-protocol-version") == [version.encode("ascii")]
                 and headers.get(b"mcp-method") == [method.encode("ascii")])
        if method in _NAMED:
            named = headers.get(b"mcp-name", [])
            valid = valid and len(named) == 1 and _decode_name(named[0]) == params.get(_NAMED[method])
    except ValueError:
        valid = False
    if not valid:
        return _error(-32020, "Match the MCP metadata headers with the request body.", rpc_id)
    if version != VERSION:
        error = _error(-32022, "Unsupported protocol version.", rpc_id)
        error["error"]["data"] = {"supported": [VERSION], "requested": version}
        return error
    client = meta.get(META + "clientInfo")
    if (not isinstance(client, dict) or any(not isinstance(client.get(k), str) or not client[k]
                                           for k in ("name", "version"))
            or not isinstance(meta.get(META + "clientCapabilities"), dict)):
        return _error(-32602, "Supply MCP client info and capabilities.", rpc_id)
    return None


async def _reply(send, status, body=b"", headers=()):
    response_headers = [(b"cache-control", b"no-store"), *headers]
    if body:
        response_headers.append((b"content-type", b"application/json"))
    await send({"type": "http.response.start", "status": status, "headers": response_headers})
    await send({"type": "http.response.body", "body": body})
