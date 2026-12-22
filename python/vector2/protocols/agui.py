"""AG-UI: agent-to-user event stream, framed for SSE and for WebSocket.

Spec: AG-UI protocol (docs.ag-ui.com, event reference). Target: the event names
RUN_STARTED, RUN_FINISHED, RUN_ERROR, TOOL_CALL_START, TOOL_CALL_ARGS, TOOL_CALL_END,
TOOL_CALL_RESULT, with camelCase fields.
Unsure: the spec adds events and optional fields often. Only the events above are used here,
and their field names must be checked against the spec before a release. No timestamps are sent.

A run is one operation call through the shared `Policy` (protocol "agui"). Its events are
bounded (at most 8 per run, 16 KiB each). A refused call ends the run with RUN_ERROR and a
safe message. Framing: SSE is `data: <json>` followed by a blank line. WebSocket sends one JSON
text message per event. Wiring these into app routes is not done here (see the P54 report).
"""

import json
import uuid
from collections.abc import Mapping

from vector2.core.unit import Caller
from vector2.protocols.policy import Policy, PolicyDenied

SPEC = "ag-ui event reference (unverified version)"
MAX_EVENTS = 8
MAX_EVENT = 16 * 1024
RUN_STARTED = "RUN_STARTED"
RUN_FINISHED = "RUN_FINISHED"
RUN_ERROR = "RUN_ERROR"
TOOL_START = "TOOL_CALL_START"
TOOL_ARGS = "TOOL_CALL_ARGS"
TOOL_END = "TOOL_CALL_END"
TOOL_RESULT = "TOOL_CALL_RESULT"


def event(kind: str, **fields) -> dict:
    """One AG-UI event. Fields are camelCase, as the spec writes them."""
    return {"type": kind, **fields}


async def run(policy: Policy, operation: str, arguments: Mapping, caller: Caller, *,
              thread_id: str | None = None, run_id: str | None = None) -> list[dict]:
    """Run one operation and return its events in order. The result is bounded and never raises."""
    thread = thread_id or uuid.uuid4().hex
    run_key = run_id or uuid.uuid4().hex
    call = uuid.uuid4().hex
    events = [event(RUN_STARTED, threadId=thread, runId=run_key),
              event(TOOL_START, toolCallId=call, toolCallName=str(operation)[:120])]
    try:
        args_text = json.dumps(dict(arguments), ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        events.append(event(TOOL_ARGS, toolCallId=call, delta=args_text))
        events.append(event(TOOL_END, toolCallId=call))
        result = await policy.invoke("agui", operation, dict(arguments), caller)
        events.append(event(TOOL_RESULT, toolCallId=call, messageId=uuid.uuid4().hex,
                            role="tool", content=json.dumps(result, ensure_ascii=False, allow_nan=False)))
        events.append(event(RUN_FINISHED, threadId=thread, runId=run_key))
    except PolicyDenied as denied:
        events.append(event(RUN_ERROR, message=denied.message, code=denied.code, runId=run_key))
    except (TypeError, ValueError):
        events.append(event(RUN_ERROR, message="Send arguments that can be encoded as JSON.",
                            code="E_VALIDATION", runId=run_key))
    try:
        return _bounded(events)
    except ValueError:
        return [event(RUN_ERROR, message="The run's events are larger than the limit.",
                      code="E_TOO_LARGE", runId=run_key)]


def _bounded(events: list[dict]) -> list[dict]:
    if len(events) > MAX_EVENTS:
        raise ValueError("A run has at most 8 events")
    for item in events:
        if len(json.dumps(item, ensure_ascii=False, allow_nan=False)) > MAX_EVENT:
            raise ValueError("An event is larger than 16 KiB")
    return events


def sse_frame(item: dict) -> bytes:
    """One Server-Sent Events frame. JSON escapes newlines, so no frame can add a second field."""
    body = json.dumps(item, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    if len(body.encode("utf-8")) > MAX_EVENT:
        raise ValueError("An event is larger than 16 KiB")
    return f"data: {body}\n\n".encode("utf-8")


def websocket_text(item: dict) -> str:
    """One WebSocket text message holding one event."""
    body = json.dumps(item, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    if len(body.encode("utf-8")) > MAX_EVENT:
        raise ValueError("An event is larger than 16 KiB")
    return body
