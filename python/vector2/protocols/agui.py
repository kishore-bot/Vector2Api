"""AG-UI: agent-to-user event stream, framed for SSE and for WebSocket.

Spec: the event names and camelCase fields come from ag-ui-protocol 1.0.0 (`EventType` and the
event classes in `ag_ui._generated.models`). On the wire each event is its enum value, such as
TEXT_MESSAGE_CONTENT. Only the events named here are sent. No timestamps are sent.
Text streams use TEXT_MESSAGE_START, TEXT_MESSAGE_CONTENT and TEXT_MESSAGE_END (see `text_events`).

A run is one operation call through the shared `Policy` (protocol "agui"). Its events are
bounded (at most 8 per run, 16 KiB each). A refused call ends the run with RUN_ERROR and a
safe message. Framing: SSE is `data: <json>` followed by a blank line. WebSocket sends one JSON
text message per event. Wiring these into app routes is not done here (see the P54 report).
"""

import json
import uuid
from collections.abc import Mapping

from vector2.core.errors import VectorError
from vector2.core.unit import Caller
from vector2.protocols.policy import Policy, PolicyDenied

SPEC = "ag-ui-protocol 1.0.0 EventType values (ag_ui._generated.models)"
MAX_EVENTS = 8
MAX_EVENT = 16 * 1024
RUN_STARTED = "RUN_STARTED"
RUN_FINISHED = "RUN_FINISHED"
RUN_ERROR = "RUN_ERROR"
TOOL_START = "TOOL_CALL_START"
TOOL_ARGS = "TOOL_CALL_ARGS"
TOOL_END = "TOOL_CALL_END"
TOOL_RESULT = "TOOL_CALL_RESULT"
TEXT_START = "TEXT_MESSAGE_START"
TEXT_CONTENT = "TEXT_MESSAGE_CONTENT"
TEXT_END = "TEXT_MESSAGE_END"
MAX_TEXT_PIECE = 8 * 1024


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


async def text_events(chunks, *, thread_id: str | None = None, run_id: str | None = None):
    """Yield the events of one streamed text message, one at a time, as text arrives.

    `chunks` is an async iterable of text, such as `AI.stream`. Each event stays under 16 KiB.
    A failure ends the run with RUN_ERROR and a safe message. Closing this generator closes `chunks`,
    which settles the model call.
    """
    thread = thread_id or uuid.uuid4().hex
    run_key = run_id or uuid.uuid4().hex
    message = uuid.uuid4().hex
    yield event(RUN_STARTED, threadId=thread, runId=run_key)
    yield event(TEXT_START, messageId=message, role="assistant")
    source = aiter(chunks)
    try:
        async for text in source:
            if type(text) is not str:
                raise TypeError("text chunks must be strings")
            for start in range(0, len(text), MAX_TEXT_PIECE):
                piece = text[start:start + MAX_TEXT_PIECE]
                if piece:
                    yield event(TEXT_CONTENT, messageId=message, delta=piece)
    except (TypeError, ValueError):
        yield event(RUN_ERROR, message="The model stream could not be shown.", code="E_STREAM", runId=run_key)
        return
    except Exception as error:  # noqa: BLE001 - only the framework's own errors have a text for clients
        message = str(error)[:512] if isinstance(error, VectorError) else ""
        yield event(RUN_ERROR, message=message or "The model stream failed.", code="E_STREAM", runId=run_key)
        return
    finally:
        close = getattr(source, "aclose", None)
        if close is not None:
            await close()
    yield event(TEXT_END, messageId=message)
    yield event(RUN_FINISHED, threadId=thread, runId=run_key)
