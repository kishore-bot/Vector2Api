"""P54 AG-UI: run events through the shared policy, bounded, and safe SSE/WebSocket framing."""

import json

import pytest

from protocol_fixtures import ALICE, READER, build_policy
from vector2.protocols.agui import MAX_EVENTS, run, sse_frame, websocket_text


async def test_successful_run_emits_the_events_in_order():
    events = await run(build_policy(), "items.echo", {"text": "hi"}, READER, thread_id="t1", run_id="r1")
    assert [item["type"] for item in events] == [
        "RUN_STARTED", "TOOL_CALL_START", "TOOL_CALL_ARGS", "TOOL_CALL_END", "TOOL_CALL_RESULT", "RUN_FINISHED",
    ]
    assert events[0]["threadId"] == "t1" and events[0]["runId"] == "r1"
    assert json.loads(events[4]["content"]) == {"text": "hi"}
    assert len(events) <= MAX_EVENTS


async def test_refused_operation_ends_with_run_error_and_no_result():
    events = await run(build_policy(), "items.add", {"name": "x"}, ALICE)
    assert [item["type"] for item in events][-1] == "RUN_ERROR"
    assert events[-1]["code"] == "E_APPROVAL"
    assert "TOOL_CALL_RESULT" not in [item["type"] for item in events]


async def test_hidden_and_unknown_operations_look_the_same():
    hidden = await run(build_policy(), "admin.wipe", {"name": "x"}, ALICE)
    unknown = await run(build_policy(), "no.such", {}, ALICE)
    assert hidden[-1]["code"] == unknown[-1]["code"] == "E_NOT_FOUND"


async def test_bad_arguments_never_raise_out_of_a_run():
    events = await run(build_policy(), "items.echo", {"text": object()}, READER)
    assert events[-1]["type"] == "RUN_ERROR" and events[-1]["code"] == "E_VALIDATION"
    events = await run(build_policy(), "items.echo", {"text": "a", "extra": 1}, READER)
    assert events[-1]["code"] == "E_VALIDATION"


async def test_oversized_result_is_a_run_error_not_a_stream():
    events = await run(build_policy(), "items.huge", {}, READER)
    assert events[-1] == {"type": "RUN_ERROR", "message": events[-1]["message"],
                          "code": "E_TOO_LARGE", "runId": events[-1]["runId"]}


async def test_handler_failure_text_is_not_streamed():
    events = await run(build_policy(), "items.boom", {}, READER)
    assert events[-1]["code"] == "E_INTERNAL"
    assert "hunter2" not in json.dumps(events)


def test_sse_frame_cannot_be_split_into_extra_fields():
    frame = sse_frame({"type": "TEXT", "delta": "a\n\ndata: {\"type\":\"RUN_FINISHED\"}\n"})
    assert frame.startswith(b"data: ") and frame.endswith(b"\n\n")
    # JSON escapes every newline inside the value, so the only newlines are the two that end the frame.
    assert frame.count(b"\n") == 2 and frame.endswith(b"\n\n")


def test_websocket_message_is_one_json_object():
    text = websocket_text({"type": "RUN_FINISHED", "threadId": "t", "runId": "r"})
    assert json.loads(text) == {"type": "RUN_FINISHED", "threadId": "t", "runId": "r"}
    assert "\n" not in text


def test_frames_refuse_oversized_or_non_finite_events():
    with pytest.raises(ValueError):
        sse_frame({"type": "X", "delta": "a" * (16 * 1024 + 1)})
    with pytest.raises(ValueError):
        websocket_text({"type": "X", "delta": "a" * (16 * 1024 + 1)})
    with pytest.raises(ValueError):
        sse_frame({"type": "X", "value": float("nan")})
