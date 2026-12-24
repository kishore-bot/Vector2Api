"""HTTP routes for the agent protocols. Opt-in: add the units you want to the App. Off by default.

Nothing here runs unless the app adds one of these units, so the fast path is unchanged.
Every route needs a token (the caller comes from the engine) unless it says `public`.
Every operation still goes through the shared `Policy`:

- `jsonrpc_unit`   POST /protocols/jsonrpc   JSON-RPC 2.0, bounded batch (`operations.list`, `operations.call`)
- `a2a_unit`       POST /protocols/a2a       A2A 0.3.0 message/send, tasks/get, tasks/cancel;
                   message/stream answers `text/event-stream`, one event as the task moves on (streamed)
- `a2a_card_unit`  GET  /.well-known/agent-card.json   public A2A card
- `agui_unit`      GET  /protocols/agui/run?operation=..&arguments=<json>   AG-UI over SSE
                   through the engine's `@stream`: flushing and client disconnect are the engine's.
                   POST /protocols/agui/run takes an AG-UI RunAgentInput (JSON) and answers SSE:
                   the operation is `forwardedProps.operation`, its arguments `forwardedProps.arguments`
- `utcp_unit`      GET  /protocols/utcp/manual   UTCP manual for the caller (HTTPS base URL)
                   POST <base path>/utcp/<name>  one tool call, the URL the manual gives for it

Spec versions: see the docstrings of `jsonrpc`, `a2a`, `agui` and `utcp`.
"""

import json
import re
from collections.abc import AsyncIterable, AsyncIterator
from dataclasses import dataclass
from urllib.parse import urlsplit

from vector2 import Caller, Reply, Request, raw, stream, unit
from vector2.protocols import agui, utcp
from vector2.protocols.a2a import A2AServer
from vector2.protocols.jsonrpc import _CODES, INTERNAL_ERROR, Rpc, _dump, _error, operations_methods
from vector2.protocols.policy import Policy, PolicyDenied

JSON = (("content-type", "application/json"),)
SSE = (("content-type", "text/event-stream"), ("cache-control", "no-cache"))
# A UTCP tool name: what `policy.visible` gives, without a slash or a dot-dot.
_TOOL = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,119}")
# HTTP status for a refused tool call, by its policy code.
_TOOL_STATUS = {"E_NOT_FOUND": 404, "E_FORBIDDEN": 403, "E_APPROVAL": 403, "E_VALIDATION": 400,
                "E_TOO_LARGE": 413, "E_OVERLOAD": 503}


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


async def _a2a_frames(request_id, first: dict, events: AsyncIterator[dict]) -> AsyncIterable[bytes]:
    """The SSE frames of message/stream, sent as each event is made. Closing this closes the events."""
    try:
        yield _frame({"jsonrpc": "2.0", "id": request_id, "result": first})
        async for item in events:
            yield _frame({"jsonrpc": "2.0", "id": request_id, "result": item})
    finally:
        await events.aclose()


def _agui_text(value) -> str | None:
    """An AG-UI id: text of at most 128 characters, or None when it is missing or not text."""
    return value if type(value) is str and 0 < len(value) <= 128 else None


async def _agui_post(policy: Policy, request: Request) -> bytes:
    """The SSE frames of one AG-UI run for a RunAgentInput. Invalid input is a RUN_ERROR event, not a 4xx."""
    parsed = _parsed(request.body)
    props = parsed.get("forwardedProps") if type(parsed) is dict else None
    props = props if type(props) is dict else {}
    operation = props.get("operation")
    arguments = props.get("arguments", {})
    thread = _agui_text(parsed.get("threadId")) if type(parsed) is dict else None
    run_id = _agui_text(parsed.get("runId")) if type(parsed) is dict else None
    if type(parsed) is not dict or type(operation) is not str or type(arguments) is not dict:
        events = [agui.event(agui.RUN_ERROR, message="Send a RunAgentInput with forwardedProps.operation "
                             "and forwardedProps.arguments (an object).", code="E_VALIDATION")]
    else:
        events = await agui.run(policy, operation, arguments, request.caller, thread_id=thread, run_id=run_id)
    return b"".join(agui.sse_frame(item) for item in events)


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
    """POST A2A JSON-RPC. `message/stream` answers SSE, one event at a time. Needs a token."""

    @unit(path=path)
    class A2A:
        @raw("POST", "/")
        async def send(self, request: Request) -> Reply:
            parsed = _parsed(request.body)
            if type(parsed) is not dict or parsed.get("method") != "message/stream":
                return _json_reply(await server.handle(request.body, request.caller))
            request_id = parsed.get("id") if type(parsed.get("id")) in (str, int, type(None)) else None
            events = server.stream_events(request.body, request.caller)
            try:
                # The first event is made before the answer starts, so a refused request is a JSON error.
                first = await anext(events)
            except PolicyDenied as denied:
                code = _CODES.get(denied.code, INTERNAL_ERROR)
                return _json_reply(_dump(_error(request_id, code, denied.message, denied.code)))
            return Reply(200, SSE, _a2a_frames(request_id, first, events))

    return A2A


def a2a_card_unit(server: A2AServer, *, path: str = "/.well-known") -> type:
    """GET the A2A agent card. Public: discovery needs no token. It lists skill names only."""

    @unit(path=path)
    class A2ACard:
        @raw("GET", "/agent-card.json", public=True)
        def card(self, request: Request) -> Reply:
            return Reply.json(server.card())

    return A2ACard


# The AG-UI events the stream route sends, one class each. The field order is the order on the wire.
@dataclass
class _Run:
    type: str
    threadId: str
    runId: str


@dataclass
class _ToolStart:
    type: str
    toolCallId: str
    toolCallName: str


@dataclass
class _ToolArgs:
    type: str
    toolCallId: str
    delta: str


@dataclass
class _ToolEnd:
    type: str
    toolCallId: str


@dataclass
class _ToolResult:
    type: str
    toolCallId: str
    messageId: str
    role: str
    content: str


@dataclass
class _RunError:
    type: str
    message: str
    code: str
    runId: str


@dataclass
class _Refused:
    """A run error from before the run had an id."""

    type: str
    message: str
    code: str


type _AguiEvent = _Run | _ToolStart | _ToolArgs | _ToolEnd | _ToolResult | _RunError | _Refused


_AGUI_EVENTS = {agui.RUN_STARTED: _Run, agui.RUN_FINISHED: _Run, agui.TOOL_START: _ToolStart,
                agui.TOOL_ARGS: _ToolArgs, agui.TOOL_END: _ToolEnd, agui.TOOL_RESULT: _ToolResult}


def _agui_event(item: dict) -> _AguiEvent:
    kind = item["type"]
    if kind == agui.RUN_ERROR:
        return _RunError(**item) if "runId" in item else _Refused(**item)
    return _AGUI_EVENTS[kind](**item)


def agui_unit(policy: Policy, *, path: str = "/protocols/agui") -> type:
    """AG-UI runs as SSE. GET takes `operation` and `arguments` (a JSON object) in the query;
    POST takes an AG-UI RunAgentInput. Needs a token."""

    @unit(path=path)
    class AgUi:
        @stream(mcp=False)
        async def run(self, caller: Caller, operation: str, arguments: str = "{}") -> AsyncIterator[_AguiEvent]:
            try:
                values = json.loads(arguments)
            except (ValueError, RecursionError):
                values = None
            if type(values) is not dict:
                events = [agui.event(agui.RUN_ERROR, message="Send arguments as a JSON object.", code="E_VALIDATION")]
            else:
                events = await agui.run(policy, operation, values, caller)
            for item in events:
                yield _agui_event(item)

        @raw("POST", "/run")
        async def post_run(self, request: Request) -> Reply:
            return Reply(200, SSE, await _agui_post(policy, request))

    return AgUi


def utcp_unit(policy: Policy, *, base_url: str, path: str = "/protocols/utcp") -> type:
    """GET the UTCP manual of the caller, and POST one tool call at `<base path>/utcp/<name>`, the
    URL the manual gives. `base_url` is checked now, at startup. Needs a token."""
    utcp.manual(policy, Caller("startup-check"), base_url=base_url)  # raises ValueError for a bad base URL
    # The tool URLs are the manual's: `<base path>/utcp/<name>`. Both routes are full paths under the root.
    calls = urlsplit(base_url).path.rstrip("/") + "/utcp"

    @unit(path="/")
    class Utcp:
        @raw("GET", f"{path.rstrip('/')}/manual")
        def manual(self, request: Request) -> Reply:
            return Reply.json(utcp.manual(policy, request.caller, base_url=base_url))

        @raw("POST", f"{calls}/{{name:*}}")
        async def call(self, request: Request) -> Reply:
            name = request.params[0] if request.params else ""
            if not _TOOL.fullmatch(name):
                return Reply.json({"error": {"code": "E_NOT_FOUND", "message": "There is no such tool."}},
                                  status=404)
            arguments = _parsed(request.body) if request.body else {}
            if type(arguments) is not dict:
                return Reply.json({"error": {"code": "E_VALIDATION",
                                             "message": "Send the arguments as a JSON object."}}, status=400)
            try:
                result = await policy.invoke("utcp", name, arguments, request.caller)
            except PolicyDenied as denied:
                status = _TOOL_STATUS.get(denied.code, 500)
                return Reply.json({"error": {"code": denied.code, "message": denied.message}}, status=status)
            return Reply.json(result)

    return Utcp
