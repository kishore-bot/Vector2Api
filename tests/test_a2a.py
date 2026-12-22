"""P54 A2A: agent card, task rules, streaming, bounded client, and policy bypass attempts."""

import json

import pytest

from protocol_fixtures import ALICE, OTHER_TENANT, READER, build_policy, resolver
from vector2 import Caller
from vector2.protocols.a2a import A2AClient, A2AServer
from vector2.protocols.policy import PolicyDenied
from vector2.protocols.remote import RemoteClient, RemoteError
from vector2.web.client import Response

URL = "https://agent.example/a2a"


def server(**changes):
    options = {"name": "Items", "description": "Item operations", "url": URL, "skills": ("items.echo",)}
    options.update(changes)
    return A2AServer(build_policy(), **options)


def message(operation, arguments, *, parts=None):
    part = {"kind": "data", "data": {"operation": operation, "arguments": arguments}}
    return {"jsonrpc": "2.0", "id": 1, "method": "message/send",
            "params": {"message": {"role": "user", "kind": "message", "messageId": "m1",
                                   "parts": parts if parts is not None else [part]}}}


async def send(srv, body, caller=READER):
    return json.loads(await srv.handle(json.dumps(body).encode(), caller))


def test_card_lists_only_declared_skills_and_never_permissions():
    card = server().card()
    assert [skill["id"] for skill in card["skills"]] == ["items.echo"]
    assert card["protocolVersion"] == "0.3.0"
    assert "items:read" not in json.dumps(card) and "items:write" not in json.dumps(card)


def test_card_refuses_a_skill_that_is_not_exposed_to_a2a():
    with pytest.raises(ValueError):
        server(skills=("items.hidden",))
    with pytest.raises(ValueError):
        server(skills=("no.such.op",))


async def test_message_runs_the_operation_and_returns_a_completed_task():
    task = (await send(server(), message("items.echo", {"text": "hi"})))["result"]
    assert task["kind"] == "task" and task["status"]["state"] == "completed"
    assert task["artifacts"][0]["parts"][0]["data"] == {"text": "hi"}


async def test_refused_operation_becomes_a_failed_task_without_artifacts():
    task = (await send(server(), message("items.add", {"name": "x"}), caller=ALICE))["result"]
    assert task["status"]["state"] == "failed"
    assert "artifacts" not in task or task["artifacts"] == []
    assert "approval" in task["status"]["message"]["parts"][0]["text"]


async def test_hidden_operations_cannot_be_reached_through_a2a():
    task = (await send(server(), message("admin.wipe", {"name": "x"}), caller=ALICE))["result"]
    assert task["status"]["state"] == "failed"
    assert "x" not in json.dumps(task.get("artifacts", []))


async def test_message_shape_is_checked():
    two_parts = message("items.echo", {"text": "a"}, parts=[
        {"kind": "data", "data": {"operation": "items.echo", "arguments": {"text": "a"}}},
        {"kind": "data", "data": {"operation": "items.echo", "arguments": {"text": "b"}}},
    ])
    assert (await send(server(), two_parts))["error"]["code"] == -32602
    text_part = message("items.echo", {"text": "a"}, parts=[{"kind": "text", "text": "hi"}])
    assert (await send(server(), text_part))["error"]["code"] == -32602
    assert (await send(server(), message("items.echo", ["x"])))["result"]["status"]["state"] == "failed"


async def test_tasks_are_private_to_their_tenant_and_user():
    srv = server()
    task_id = (await send(srv, message("items.echo", {"text": "a"}), caller=READER))["result"]["id"]
    get = {"jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": task_id}}
    assert (await send(srv, get, caller=READER))["result"]["id"] == task_id
    assert (await send(srv, get, caller=ALICE))["error"]["code"] == -32001
    assert (await send(srv, get, caller=OTHER_TENANT))["error"]["code"] == -32001


async def test_finished_tasks_cannot_be_canceled():
    srv = server()
    task_id = (await send(srv, message("items.echo", {"text": "a"})))["result"]["id"]
    cancel = {"jsonrpc": "2.0", "id": 3, "method": "tasks/cancel", "params": {"id": task_id}}
    assert (await send(srv, cancel))["error"]["code"] == -32602


async def test_stream_yields_working_artifact_and_final_states():
    events = await server().stream(json.dumps({**message("items.echo", {"text": "a"}), "method": "message/stream"}).encode(), READER)
    assert [event["kind"] for event in events] == ["status-update", "artifact-update", "status-update"]
    assert events[0]["final"] is False
    assert events[-1]["final"] is True and events[-1]["status"]["state"] == "completed"


async def test_stream_of_a_refused_call_has_no_artifact_event():
    events = await server().stream(json.dumps({**message("items.add", {"name": "x"}), "method": "message/stream"}).encode(), ALICE)
    assert [event["kind"] for event in events] == ["status-update", "status-update"]
    assert events[-1]["status"]["state"] == "failed"


async def test_stream_rejects_other_methods_and_bad_json():
    srv = server()
    with pytest.raises(PolicyDenied):
        await srv.stream(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tasks/get"}).encode(), READER)
    with pytest.raises(PolicyDenied):
        await srv.stream(b"{bad", READER)


async def test_task_store_is_bounded():
    srv = server(max_tasks=1)
    first = (await send(srv, message("items.echo", {"text": "a"})))["result"]
    second = (await send(srv, message("items.echo", {"text": "b"})))["result"]
    assert first["id"] != second["id"]
    assert second["status"]["state"] == "completed"
    with pytest.raises(ValueError):
        server(max_tasks=257)


def remote_card_transport(calls):
    def transport(target, method, headers, body, timeout, limit):
        calls.append({"method": method, "host": target.host, "headers": dict(headers),
                      "body": json.loads(body) if body else None, "timeout": timeout, "limit": limit})
        if method == "GET":
            return Response(200, {}, json.dumps(server().card()).encode())
        reply = {"jsonrpc": "2.0", "id": calls[-1]["body"]["id"], "result": {"kind": "task", "id": "t1"}}
        return Response(200, {}, json.dumps(reply).encode())
    return transport


async def test_client_fetches_the_card_and_sends_a_message_over_https_with_a_token():
    calls = []
    client = A2AClient(URL, ["agent.example"], token="t0k", transport=remote_card_transport(calls),
                       resolve=resolver)
    card = await client.card("https://agent.example")
    assert card["name"] == "Items"
    assert calls[0]["method"] == "GET" and calls[0]["headers"]["authorization"] == "Bearer t0k"
    assert calls[0]["timeout"] <= 30 and calls[0]["limit"] <= 256 * 1024
    result = await client.send("items.echo", {"text": "a"})
    assert result["id"] == "t1"
    assert calls[1]["body"]["method"] == "message/send"


async def test_client_refuses_http_hosts_outside_the_allowlist_and_long_timeouts():
    calls = []
    client = A2AClient(URL, ["agent.example"], transport=remote_card_transport(calls), resolve=resolver)
    for url in ("http://agent.example", "https://evil.example", "https://agent.example:8443",
                "https://user:pw@agent.example", "https://agent.example/x#frag"):
        with pytest.raises(RemoteError):
            await client.card(url)
    assert calls == []
    with pytest.raises(ValueError):
        RemoteClient(["agent.example"], timeout=60)
    with pytest.raises(ValueError):
        RemoteClient([], timeout=5)


async def test_client_refuses_redirects_and_oversized_replies():
    def redirect(target, method, headers, body, timeout, limit):
        return Response(302, {"location": "https://evil.example/"}, b"")

    with pytest.raises(RemoteError):
        await A2AClient(URL, ["agent.example"], transport=redirect, resolve=resolver).card("https://agent.example")

    def oversized(target, method, headers, body, timeout, limit):
        return Response(200, {}, b"x" * (256 * 1024 + 1))

    with pytest.raises(RemoteError):
        await A2AClient(URL, ["agent.example"], transport=oversized, resolve=resolver).card("https://agent.example")


async def test_client_reports_a_refused_message_without_its_details():
    def refused(target, method, headers, body, timeout, limit):
        return Response(200, {}, json.dumps({"jsonrpc": "2.0", "id": 1,
                                             "error": {"code": -32001, "message": "secret detail"}}).encode())

    with pytest.raises(RemoteError) as error:
        await A2AClient(URL, ["agent.example"], transport=refused, resolve=resolver).send("items.echo", {"text": "a"})
    assert "secret detail" not in str(error.value)


async def test_server_ignores_a_caller_tenant_it_was_not_given_by_the_policy():
    srv = server()
    stranger = Caller("green", "eve", ("items:read",))
    task = (await send(srv, message("items.list", {}), caller=stranger))["result"]
    assert task["artifacts"][0]["parts"][0]["data"]["tenant"] == "green"
