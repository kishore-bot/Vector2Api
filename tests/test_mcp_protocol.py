"""Exercise the MCP stdio protocol with in-memory client and server streams."""

import json
from io import BytesIO

import pytest

from vector2.devtools.mcp.protocol import serve


TOOLS = [{"name": "project_map", "inputSchema": {"type": "object"}}]


def request(method, request_id, **params):
    return {"jsonrpc": "2.0", "method": method, "id": request_id, "params": params}


def handshake(version="2025-11-25"):
    return [
        request("initialize", 0, protocolVersion=version, capabilities={},
                clientInfo={"name": "client", "version": "1"}),
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
    ]


def exchange(messages, call=lambda name, arguments: arguments, resource=lambda name: {"name": name}):
    source = BytesIO(b"".join(
        message if isinstance(message, bytes) else json.dumps(message).encode("utf-8") + b"\n"
        for message in messages
    ))
    sink = BytesIO()
    assert serve(source, sink, TOOLS, call, resource) == 0
    return [json.loads(line) for line in sink.getvalue().splitlines()]


@pytest.mark.parametrize(("requested", "negotiated", "structured"), [
    ("2025-11-25", "2025-11-25", True),
    ("2025-06-18", "2025-06-18", True),
    ("2025-03-26", "2025-03-26", False),
    ("2024-11-05", "2024-11-05", False),
    ("future-version", "2025-11-25", True),
])
def test_protocol_negotiation(requested, negotiated, structured):
    initialized, tools, called = exchange(handshake(requested) + [
        request("tools/list", 1),
        request("tools/call", "client-2", name="project_map", arguments={"label": "line\nbreak"}),
    ])
    assert initialized["result"]["protocolVersion"] == negotiated
    assert initialized["result"]["capabilities"] == {"tools": {}, "resources": {}, "prompts": {}}
    assert tools["result"]["tools"] == TOOLS
    assert called["id"] == "client-2"
    assert json.loads(called["result"]["content"][0]["text"]) == {"label": "line\nbreak"}
    assert ("structuredContent" in called["result"]) == structured


def test_oversized_id_cannot_overflow_the_error_response():
    invalid, pong = exchange([request("ping", "x" * 1025), request("ping", 1)])
    assert invalid["error"]["code"] == -32600
    assert pong["result"] == {}


def test_resource_and_prompt_discovery():
    _, resources, resource, templates, prompts, prompt = exchange(handshake() + [
        request("resources/list", 1), request("resources/read", 2, uri="vector://contracts"),
        request("resources/templates/list", 3), request("prompts/list", 4),
        request("prompts/get", 5, name="explain_project"),
    ])
    assert {entry["name"] for entry in resources["result"]["resources"]} == {
        "architecture", "contracts", "schemas", "docs",
    }
    contents = resource["result"]["contents"][0]
    assert contents["uri"] == "vector://contracts"
    assert json.loads(contents["text"]) == {"name": "contracts"}
    assert templates["result"]["resourceTemplates"] == []
    assert {entry["name"] for entry in prompts["result"]["prompts"]} == {"explain_project", "review_change"}
    message = prompt["result"]["messages"][0]
    assert message["role"] == "user"
    assert "vector://architecture" in message["content"]["text"]


def test_handshake_and_invalid_requests_do_not_dispatch_tools():
    dispatched = []
    initialize, ready = handshake()
    replies = exchange([
        request("ping", 1), request("tools/list", 2),
        request("initialize", 3, protocolVersion="2025-11-25"),
        initialize, request("tools/list", 4), ready,
        request("tools/call", 5, name="missing"), request("tools/call", 6, name="project_map", arguments=[]),
        request("resources/read", 7, uri="file:///private"), request("prompts/get", 8, name="missing"),
        {"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "project_map"}},
        {"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 5}},
        request("never-supported", 9), request("tools/list", True),
    ], call=lambda *args: dispatched.append(args))
    assert replies[0]["result"] == {}
    assert replies[4]["error"]["code"] == -32000
    assert [reply["error"]["code"] for reply in replies if "error" in reply] == [
        -32000, -32602, -32000, -32602, -32602, -32002, -32602, -32601, -32600,
    ]
    assert dispatched == []


def test_malformed_or_oversize_input_keeps_the_next_frame_aligned():
    _, invalid_text, invalid_utf8, invalid_number, batch, oversized, ping = exchange(handshake() + [
        b"{broken\n", b"\xff\n", b'{"value":1e1000}\n', b"[]\n",
        b"x" * (512 * 1024) + b"\n", request("ping", 1),
    ])
    assert [response["error"]["code"] for response in (
        invalid_text, invalid_utf8, invalid_number, batch, oversized,
    )] == [-32700, -32700, -32700, -32600, -32700]
    assert ping == {"jsonrpc": "2.0", "id": 1, "result": {}}


def test_large_payload_and_callback_exceptions_return_safe_errors():
    def call(name, arguments):
        if arguments:
            raise RuntimeError("private callback details")
        return {"large": "x" * (1024 * 1024)}

    _, oversized, failed, ping = exchange(handshake() + [
        request("tools/call", 1, name="project_map"),
        request("tools/call", 2, name="project_map", arguments={"fail": True}),
        request("ping", 3),
    ], call=call)
    assert oversized["error"]["code"] == -32000
    assert failed["error"]["code"] == -32603
    assert "private" not in json.dumps(failed)
    assert ping["result"] == {}


def test_tool_can_return_an_execution_error():
    _, failed = exchange(handshake() + [request("tools/call", 1, name="project_map")],
                         call=lambda *_: {"isError": True, "message": "Fix the project configuration."})
    assert failed["result"]["isError"] is True
    assert json.loads(failed["result"]["content"][0]["text"])["message"] == "Fix the project configuration."


def test_tool_argument_error_uses_protocol_code_without_reflecting_callback_details():
    def call(name, arguments):
        raise ValueError("private callback details")

    _, failed = exchange(handshake() + [request("tools/call", 1, name="project_map")], call=call)
    assert failed["error"]["code"] == -32602
    assert "private" not in json.dumps(failed)


def test_modern_discovery_probe_can_fall_back_to_initialize():
    discovery, initialized = exchange([request("server/discover", "discovery")] + handshake())
    assert discovery["error"]["code"] == -32601
    assert initialized["result"]["protocolVersion"] == "2025-11-25"
