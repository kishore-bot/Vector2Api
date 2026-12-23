"""Agent protocol routes over real HTTP/3 (curl as the independent client).

JSON-RPC, A2A (including message/stream), AG-UI over SSE, the UTCP manual and the agent card.
Every call goes through the shared Policy, so the policy denials are checked over the wire too.
"""

import asyncio
import json

from protocol_fixtures import ALICE, READER, build_policy
from vector2 import App
from vector2.protocols.a2a import A2AServer
from vector2.protocols.serve import a2a_card_unit, a2a_unit, agui_unit, jsonrpc_unit, utcp_unit
from vector2.core.osfs import selector_loop_factory

ALICE_TOKEN = "alice-token"
READER_TOKEN = "reader-token"
TOKENS = {ALICE_TOKEN: ALICE, READER_TOKEN: READER}
URL = "https://agent.example/protocols/a2a"


async def call(tls, port, method, path, *options, token=None, body=None):
    """One request. Returns (status, headers, body) with lower-case header names."""
    extra = ["--data-binary", body, "-H", "Content-Type: application/json"] if body is not None else []
    process = await tls.start(port, path, "-i", "-X", method, *extra, *options, token=token)
    out, _ = await process.communicate()
    head, _, rest = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers.setdefault(name.lower(), []).append(value.strip())
    return status, headers, rest


def sse_events(body: bytes) -> list[dict]:
    """The JSON of each `data:` frame, in order."""
    return [json.loads(line[len(b"data: "):]) for line in body.split(b"\n\n") if line.startswith(b"data: ")]


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def rpc(method, params=None, request_id=1):
    return json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params or {}})


def jsonrpc_app():
    return App(jsonrpc_unit(build_policy()), a2a_unit(A2AServer(build_policy(), name="Items", description="d", url=URL,
                                                               skills=("items.echo",))),
               tokens=TOKENS, config={})


def test_jsonrpc_valid_call_returns_the_result_over_http(tls):
    async def main(server):
        body = rpc("operations.call", {"name": "items.echo", "arguments": {"text": "hi"}})
        status, headers, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=ALICE_TOKEN, body=body)
        assert status == 200
        assert headers["content-type"] == ["application/json"]
        assert json.loads(out) == {"jsonrpc": "2.0", "id": 1, "result": {"text": "hi"}}

    serve(App(jsonrpc_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_jsonrpc_standard_error_codes_over_http(tls):
    cases = [
        ("{not json", -32700),
        ('{"jsonrpc":"1.0","id":1,"method":"operations.list"}', -32600),
        ('[1]', -32600),
        (rpc("no.such.method"), -32601),
        (rpc("operations.call", {"name": "items.echo", "arguments": {}, "extra": 1}), -32602),
    ]

    async def main(server):
        for body, code in cases:
            _, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=ALICE_TOKEN, body=body)
            reply = json.loads(out)
            reply = reply[0] if type(reply) is list else reply
            assert reply["error"]["code"] == code, body

    serve(App(jsonrpc_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_jsonrpc_batch_limit_is_enforced_over_http(tls):
    async def main(server):
        ok = "[" + ",".join(rpc("operations.list", request_id=n) for n in range(16)) + "]"
        status, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=ALICE_TOKEN, body=ok)
        assert status == 200 and len(json.loads(out)) == 16
        too_many = "[" + ",".join(rpc("operations.list", request_id=n) for n in range(17)) + "]"
        _, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=ALICE_TOKEN, body=too_many)
        assert json.loads(out)["error"]["code"] == -32600

    serve(App(jsonrpc_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_jsonrpc_policy_denials_are_refused_over_http(tls):
    async def main(server):
        hidden = rpc("operations.call", {"name": "admin.wipe", "arguments": {"name": "x"}})
        _, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=READER_TOKEN, body=hidden)
        assert json.loads(out)["error"]["code"] == -32001
        approval = rpc("operations.call", {"name": "items.add", "arguments": {"name": "x"}})
        _, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=ALICE_TOKEN, body=approval)
        assert json.loads(out)["error"]["code"] == -32004
        listing = rpc("operations.list")
        _, _, out = await call(tls, server.port, "POST", "/protocols/jsonrpc", token=READER_TOKEN, body=listing)
        names = {op["name"] for op in json.loads(out)["result"]["operations"]}
        assert "items.add" not in names and "items.list" in names

    serve(App(jsonrpc_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_protocol_routes_need_a_token(tls):
    async def main(server):
        status, _, _ = await call(tls, server.port, "POST", "/protocols/jsonrpc", body=rpc("operations.list"))
        assert status == 401

    serve(App(jsonrpc_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_a2a_message_send_and_tasks_get_over_http(tls):
    send = json.dumps({"jsonrpc": "2.0", "id": 7, "method": "message/send", "params": {"message": {
        "role": "user", "kind": "message", "messageId": "m1",
        "parts": [{"kind": "data", "data": {"operation": "items.echo", "arguments": {"text": "hi"}}}]}}})

    async def main(server):
        _, _, out = await call(tls, server.port, "POST", "/protocols/a2a", token=ALICE_TOKEN, body=send)
        task = json.loads(out)["result"]
        assert task["status"]["state"] == "completed"
        get = rpc("tasks/get", {"id": task["id"]}, request_id=8)
        _, _, out = await call(tls, server.port, "POST", "/protocols/a2a", token=ALICE_TOKEN, body=get)
        assert json.loads(out)["result"]["id"] == task["id"]
        _, _, out = await call(tls, server.port, "POST", "/protocols/a2a", token=READER_TOKEN, body=get)
        assert json.loads(out)["error"]["code"] == -32001

    serve(jsonrpc_app(), tls, main)


def test_a2a_message_stream_sends_ordered_sse_and_ends(tls):
    stream_body = json.dumps({"jsonrpc": "2.0", "id": 3, "method": "message/stream", "params": {"message": {
        "role": "user", "kind": "message", "messageId": "m2",
        "parts": [{"kind": "data", "data": {"operation": "items.echo", "arguments": {"text": "hi"}}}]}}})

    async def main(server):
        status, headers, out = await call(tls, server.port, "POST", "/protocols/a2a", token=ALICE_TOKEN,
                                          body=stream_body)
        assert status == 200
        assert headers["content-type"] == ["text/event-stream"]
        events = [item["result"] for item in sse_events(out)]
        assert [item["kind"] for item in events] == ["status-update", "artifact-update", "status-update"]
        assert [item["status"]["state"] for item in events if item["kind"] == "status-update"] == ["working", "completed"]
        assert events[-1]["final"] is True

    serve(jsonrpc_app(), tls, main)


def test_a2a_stream_refused_operation_is_a_failed_task(tls):
    stream_body = json.dumps({"jsonrpc": "2.0", "id": 4, "method": "message/stream", "params": {"message": {
        "role": "user", "kind": "message", "messageId": "m3",
        "parts": [{"kind": "data", "data": {"operation": "items.add", "arguments": {"name": "x"}}}]}}})

    async def main(server):
        _, _, out = await call(tls, server.port, "POST", "/protocols/a2a", token=ALICE_TOKEN, body=stream_body)
        final = sse_events(out)[-1]["result"]
        assert final["status"]["state"] == "failed" and final["final"] is True

    serve(jsonrpc_app(), tls, main)


def test_agui_run_streams_events_in_order_and_ends(tls):
    async def main(server):
        status, headers, out = await call(
            tls, server.port, "GET", "/protocols/agui/run",
            "-G", "--data-urlencode", "operation=items.echo", "--data-urlencode", 'arguments={"text":"hi"}',
            "-H", "Accept: text/event-stream", token=ALICE_TOKEN,
        )
        assert status == 200
        assert headers["content-type"] == ["text/event-stream"]
        types = [item["type"] for item in sse_events(out)]
        assert types == ["RUN_STARTED", "TOOL_CALL_START", "TOOL_CALL_ARGS", "TOOL_CALL_END",
                         "TOOL_CALL_RESULT", "RUN_FINISHED"]

    serve(App(agui_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_agui_refused_run_ends_with_run_error(tls):
    async def main(server):
        _, _, out = await call(
            tls, server.port, "GET", "/protocols/agui/run",
            "-G", "--data-urlencode", "operation=items.add", "--data-urlencode", 'arguments={"name":"x"}',
            "-H", "Accept: text/event-stream", token=ALICE_TOKEN,
        )
        events = sse_events(out)
        assert events[-1]["type"] == "RUN_ERROR" and events[-1]["code"] == "E_APPROVAL"
        assert "TOOL_CALL_RESULT" not in [item["type"] for item in events]

    serve(App(agui_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_utcp_manual_lists_only_what_the_caller_may_use(tls):
    async def main(server):
        status, _, out = await call(tls, server.port, "GET", "/protocols/utcp/manual", token=READER_TOKEN)
        assert status == 200
        names = {tool["name"] for tool in json.loads(out)["tools"]}
        assert "items.list" in names and "items.add" not in names
        _, _, out = await call(tls, server.port, "GET", "/protocols/utcp/manual", token=ALICE_TOKEN)
        assert "items.add" in {tool["name"] for tool in json.loads(out)["tools"]}

    serve(App(utcp_unit(build_policy(), base_url="https://api.example"), tokens=TOKENS, config={}), tls, main)


def test_agent_card_is_public_and_lists_skill_names_only(tls):
    server_obj = A2AServer(build_policy(), name="Items", description="d", url=URL, skills=("items.echo",))

    async def main(server):
        status, _, out = await call(tls, server.port, "GET", "/.well-known/agent-card.json")
        assert status == 200
        card = json.loads(out)
        assert [skill["id"] for skill in card["skills"]] == ["items.echo"]
        assert "items:read" not in out.decode()

    serve(App(a2a_card_unit(server_obj), tokens=TOKENS, config={}), tls, main)


def test_agui_post_takes_a_run_agent_input_and_streams_the_run(tls):
    run_input = json.dumps({"threadId": "thread-1", "runId": "run-1", "messages": [], "tools": [], "state": {},
                            "forwardedProps": {"operation": "items.echo", "arguments": {"text": "hi"}}})

    async def main(server):
        status, headers, out = await call(tls, server.port, "POST", "/protocols/agui/run", token=ALICE_TOKEN,
                                          body=run_input)
        assert status == 200
        assert headers["content-type"] == ["text/event-stream"]
        events = sse_events(out)
        assert [item["type"] for item in events] == ["RUN_STARTED", "TOOL_CALL_START", "TOOL_CALL_ARGS",
                                                     "TOOL_CALL_END", "TOOL_CALL_RESULT", "RUN_FINISHED"]
        assert events[0]["threadId"] == "thread-1" and events[0]["runId"] == "run-1"

    serve(App(agui_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_agui_post_without_an_operation_is_a_run_error(tls):
    async def main(server):
        status, _, out = await call(tls, server.port, "POST", "/protocols/agui/run", token=ALICE_TOKEN,
                                    body='{"threadId":"t","runId":"r","forwardedProps":{}}')
        assert status == 200
        events = sse_events(out)
        assert events == [{"type": "RUN_ERROR", "message": events[0]["message"], "code": "E_VALIDATION"}]

    serve(App(agui_unit(build_policy()), tokens=TOKENS, config={}), tls, main)


def test_utcp_tool_route_runs_the_tool_at_the_manual_url(tls):
    async def main(server):
        _, _, out = await call(tls, server.port, "GET", "/protocols/utcp/manual", token=ALICE_TOKEN)
        tool = next(item for item in json.loads(out)["tools"] if item["name"] == "items.echo")
        assert tool["tool_call_template"]["url"] == "https://api.example/utcp/items.echo"
        status, headers, out = await call(tls, server.port, "POST", "/utcp/items.echo", token=ALICE_TOKEN,
                                          body='{"text":"hi"}')
        assert status == 200
        assert headers["content-type"] == ["application/json"]
        assert json.loads(out) == {"text": "hi"}

    serve(App(utcp_unit(build_policy(), base_url="https://api.example"), tokens=TOKENS, config={}), tls, main)


def test_utcp_tool_route_refuses_what_the_policy_refuses(tls):
    async def main(server):
        # Needs approval: refused with the policy code and an HTTP status, not run.
        status, _, out = await call(tls, server.port, "POST", "/utcp/items.add", token=ALICE_TOKEN,
                                    body='{"name":"x"}')
        assert status == 403
        assert json.loads(out)["error"]["code"] == "E_APPROVAL"
        # Not a tool of this manual, or not a name at all: 404, before the policy runs.
        assert (await call(tls, server.port, "POST", "/utcp/no.such", token=ALICE_TOKEN, body="{}"))[0] == 404
        assert (await call(tls, server.port, "POST", "/utcp/a..b", token=ALICE_TOKEN, body="{}"))[0] == 404
        # Arguments must be a JSON object.
        assert (await call(tls, server.port, "POST", "/utcp/items.echo", token=ALICE_TOKEN, body="[1]"))[0] == 400
        # And a tool call needs a token.
        assert (await call(tls, server.port, "POST", "/utcp/items.echo", body='{"text":"x"}'))[0] == 401

    serve(App(utcp_unit(build_policy(), base_url="https://api.example"), tokens=TOKENS, config={}), tls, main)
