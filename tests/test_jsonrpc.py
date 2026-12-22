"""P54 JSON-RPC 2.0: limits, batches, auth, and the shared policy bridge."""

import json

from protocol_fixtures import ALICE, READER, build_policy
from vector2.protocols.jsonrpc import MAX_BATCH, MAX_BODY, Rpc, operations_methods


def rpc_for(policy=None, **limits):
    policy = policy or build_policy()
    return Rpc(operations_methods(policy), **limits)


def call(body, *, caller=READER, rpc=None):
    raw = body if isinstance(body, bytes) else json.dumps(body).encode()
    return (rpc or rpc_for()).handle(raw, caller)


def request(name, arguments, request_id=1):
    return {"jsonrpc": "2.0", "id": request_id, "method": "operations.call",
            "params": {"name": name, "arguments": arguments}}


async def test_single_call_returns_the_result_and_the_id():
    reply = json.loads(await call(request("items.echo", {"text": "hi"}, request_id="abc")))
    assert reply == {"jsonrpc": "2.0", "id": "abc", "result": {"text": "hi"}}


async def test_listing_shows_only_what_the_caller_may_use():
    reply = json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "operations.list"}))
    names = {op["name"] for op in reply["result"]["operations"]}
    assert "items.add" not in names and "admin.wipe" not in names and "items.list" in names
    admin_view = json.loads(await call({"jsonrpc": "2.0", "id": 2, "method": "operations.list"}, caller=ALICE))
    assert "items.add" in {op["name"] for op in admin_view["result"]["operations"]}


async def test_notification_runs_but_gets_no_reply():
    body = {"jsonrpc": "2.0", "method": "operations.call",
            "params": {"name": "items.echo", "arguments": {"text": "x"}}}
    assert await call(body) is None


async def test_batch_answers_in_one_array_and_skips_notifications():
    batch = [
        request("items.echo", {"text": "a"}, request_id=1),
        {"jsonrpc": "2.0", "method": "operations.call", "params": {"name": "items.echo", "arguments": {"text": "b"}}},
        request("items.echo", {"text": "c"}, request_id=3),
    ]
    replies = json.loads(await call(batch))
    assert [item["id"] for item in replies] == [1, 3]
    assert replies[1]["result"] == {"text": "c"}


async def test_batch_of_only_notifications_has_no_body():
    batch = [{"jsonrpc": "2.0", "method": "operations.list"}]
    assert await call(batch) is None


async def test_batch_limits_are_enforced():
    too_many = [request("items.echo", {"text": "a"}, request_id=i) for i in range(MAX_BATCH + 1)]
    reply = json.loads(await call(too_many))
    assert reply["error"]["code"] == -32600
    assert json.loads(await call([]))["error"]["code"] == -32600
    assert len(json.loads(await call([request("items.echo", {"text": "a"}, i)
                                       for i in range(MAX_BATCH)]))) == MAX_BATCH


async def test_body_size_limit_is_enforced():
    body = b'{"jsonrpc":"2.0","id":1,"method":"operations.list","params":{"pad":"' + b"x" * MAX_BODY + b'"}}'
    assert json.loads(await call(body))["error"]["code"] == -32600


async def test_malformed_bodies_get_standard_errors():
    assert json.loads(await call(b"{not json"))["error"]["code"] == -32700
    assert json.loads(await call(b'{"jsonrpc":"2.0","id":1,"id":2,"method":"operations.list"}'))["error"]["code"] == -32700
    assert json.loads(await call(b'{"jsonrpc":"2.0","id":1,"method":"operations.list","params":NaN}'))["error"]["code"] == -32700
    assert json.loads(await call(b"5"))["error"]["code"] == -32600
    assert json.loads(await call({"jsonrpc": "1.0", "id": 1, "method": "operations.list"}))["error"]["code"] == -32600
    assert json.loads(await call({"jsonrpc": "2.0", "id": [1], "method": "operations.list"}))["error"]["code"] == -32600
    assert json.loads(await call({"jsonrpc": "2.0", "id": True, "method": "operations.list"}))["error"]["code"] == -32600


async def test_unknown_methods_and_reserved_prefix_are_not_found():
    assert json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "nope"}))["error"]["code"] == -32601
    assert json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "rpc.discover"}))["error"]["code"] == -32601
    assert json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "operations.list", "params": [1]}))["error"]["code"] == -32602


async def test_policy_denials_map_to_stable_error_codes():
    hidden = json.loads(await call(request("admin.wipe", {"name": "x"})))
    assert hidden["error"]["code"] == -32001
    assert hidden["error"]["data"]["code"] == "E_NOT_FOUND"
    approval = json.loads(await call(request("items.add", {"name": "x"}), caller=ALICE))
    assert approval["error"]["code"] == -32004
    assert approval["error"]["data"]["code"] == "E_APPROVAL"
    unknown_field = json.loads(await call(request("items.echo", {"text": "a", "role": "admin"})))
    assert unknown_field["error"]["code"] == -32602


async def test_policy_bypass_attempts_are_refused():
    # Extra keys in the envelope or the params, and a non-object arguments value, cannot skip the policy.
    extra = json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "operations.call",
                                   "params": {"name": "items.add", "arguments": {"name": "x"}, "approved": True}},
                                  caller=ALICE))
    assert extra["error"]["code"] == -32602
    as_list = json.loads(await call(request("items.echo", ["text"])))
    assert as_list["error"]["code"] == -32602
    no_name = json.loads(await call({"jsonrpc": "2.0", "id": 1, "method": "operations.call",
                                     "params": {"arguments": {}}}))
    assert no_name["error"]["code"] == -32602


async def test_internal_errors_do_not_leak_their_text():
    reply = json.loads(await call(request("items.boom", {})))
    assert reply["error"] == {"code": -32603, "message": reply["error"]["message"], "data": {"code": "E_INTERNAL"}}
    assert "hunter2" not in json.dumps(reply)


async def test_oversized_reply_becomes_a_small_error():
    reply = json.loads(await call(request("items.huge", {})))
    assert reply["error"]["data"]["code"] == "E_TOO_LARGE"


def test_limits_cannot_be_raised_above_the_rules():
    import pytest

    with pytest.raises(ValueError):
        Rpc({}, max_body=MAX_BODY + 1)
    with pytest.raises(ValueError):
        Rpc({}, max_batch=MAX_BATCH + 1)
