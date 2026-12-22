"""HTTP routes for the agent protocols. Opt-in: add the units you want to the App. Off by default.

Nothing here runs unless the app adds one of these units, so the fast path is unchanged.
Every route needs a token (the caller comes from the engine) unless it says `public`.
Every operation still goes through the shared `Policy`:

- `jsonrpc_unit`   POST /protocols/jsonrpc   JSON-RPC 2.0, bounded batch (`operations.list`, `operations.call`)
- `a2a_unit`       POST /protocols/a2a       A2A 0.3.0 message/send, tasks/get, tasks/cancel;
                   message/stream answers `text/event-stream` (the events are bounded, so the body is complete)
- `a2a_card_unit`  GET  /.well-known/agent-card.json   public A2A card
- `agui_unit`      GET  /protocols/agui/run?operation=..&arguments=<json>   AG-UI over SSE
                   through the engine's `@stream`: flushing and client disconnect are the engine's
- `utcp_unit`      GET  /protocols/utcp/manual   UTCP manual for the caller (HTTPS base URL)

Spec versions: see the docstrings of `jsonrpc`, `a2a`, `agui` and `utcp`.
"""

import json
from collections.abc import AsyncIterator

from vector2 import Caller, Reply, Request, raw, stream, unit
from vector2.protocols import agui, utcp
from vector2.protocols.a2a import A2AServer
from vector2.protocols.jsonrpc import _CODES, INTERNAL_ERROR, Rpc, _dump, _error, operations_methods
from vector2.protocols.policy import Policy, PolicyDenied

JSON = (("content-type", "application/json"),)
SSE = (("content-type", "text/event-stream"), ("cache-control", "no-cache"))


def _json_reply(body: bytes | None) -> Reply:
    """A JSON-RPC answer, or 204 when the request had only notifications."""
    if body is None:
        return Reply(204)
    return Reply(200, JSON, body)


def _parsed(body: bytes):
    try:
        return json.loads(body)
    except (ValueError, RecursionError):
        return None


def _frame(item: dict) -> bytes:
    """One SSE frame. The A2A events may be larger than AG-UI's 16 KiB, but the policy caps results at 256 KiB."""
    return f"data: {json.dumps(item, ensure_ascii=False, allow_nan=False, separators=(',', ':'))}\n\n".encode("utf-8")


def jsonrpc_unit(policy: Policy, *, path: str = "/protocols/jsonrpc") -> type:
    """POST JSON-RPC 2.0 over the operations of `policy`. Needs a token."""
    rpc = Rpc(operations_methods(policy, "jsonrpc"))

    @unit(path=path)
    class JsonRpc:
        @raw("POST", "/")
        async def call(self, request: Request) -> Reply:
            return _json_reply(await rpc.handle(request.body, request.caller))

    return JsonRpc


def a2a_unit(server: A2AServer, *, path: str = "/protocols/a2a") -> type:
    """POST A2A JSON-RPC. `message/stream` answers bounded SSE. Needs a token."""

    @unit(path=path)
    class A2A:
        @raw("POST", "/")
        async def send(self, request: Request) -> Reply:
            parsed = _parsed(request.body)
            if type(parsed) is not dict or parsed.get("method") != "message/stream":
                return _json_reply(await server.handle(request.body, request.caller))
            request_id = parsed.get("id") if type(parsed.get("id")) in (str, int, type(None)) else None
            try:
                events = await server.stream(request.body, request.caller)
            except PolicyDenied as denied:
                code = _CODES.get(denied.code, INTERNAL_ERROR)
                return _json_reply(_dump(_error(request_id, code, denied.message, denied.code)))
            frames = b"".join(_frame({"jsonrpc": "2.0", "id": request_id, "result": item}) for item in events)
            return Reply(200, SSE, frames)

    return A2A


def a2a_card_unit(server: A2AServer, *, path: str = "/.well-known") -> type:
    """GET the A2A agent card. Public: discovery needs no token. It lists skill names only."""

    @unit(path=path)
    class A2ACard:
        @raw("GET", "/agent-card.json", public=True)
        def card(self, request: Request) -> Reply:
            return Reply.json(server.card())

    return A2ACard


def agui_unit(policy: Policy, *, path: str = "/protocols/agui") -> type:
    """GET one AG-UI run as SSE. Query: `operation` and `arguments` (a JSON object). Needs a token."""

    @unit(path=path)
    class AgUi:
        @stream(mcp=False)
        async def run(self, caller: Caller, operation: str, arguments: str = "{}") -> AsyncIterator[dict]:
            try:
                values = json.loads(arguments)
            except (ValueError, RecursionError):
                values = None
            if type(values) is not dict:
                events = [agui.event(agui.RUN_ERROR, message="Send arguments as a JSON object.", code="E_VALIDATION")]
            else:
                events = await agui.run(policy, operation, values, caller)
            for item in events:
                yield item

    return AgUi


def utcp_unit(policy: Policy, *, base_url: str, path: str = "/protocols/utcp") -> type:
    """GET the UTCP manual of the caller. `base_url` is checked now, at startup. Needs a token.

    The manual's tool URLs (`<base_url>/utcp/<name>`) are NOT served by this unit: raw routes have no
    path parameters, so per-tool call routes need a design decision first.
    """
    utcp.manual(policy, Caller("startup-check"), base_url=base_url)  # raises ValueError for a bad base URL

    @unit(path=path)
    class Utcp:
        @raw("GET", "/manual")
        def manual(self, request: Request) -> Reply:
            return Reply.json(utcp.manual(policy, request.caller, base_url=base_url))

    return Utcp
