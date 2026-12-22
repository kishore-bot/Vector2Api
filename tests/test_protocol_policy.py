"""P54 shared operation policy: every protocol goes through these same checks."""

import pytest

from protocol_fixtures import ALICE, NOBODY, OTHER_TENANT, READER, build_policy
from vector2.protocols.policy import Operation, Policy, PolicyDenied


async def test_visible_lists_only_permitted_and_exposed_operations():
    policy = build_policy()
    names = {op["name"] for op in policy.visible(READER, "jsonrpc")}
    assert names == {"items.list", "items.echo", "items.boom", "items.notjson", "items.huge"}
    assert "items.add" in {op["name"] for op in policy.visible(ALICE, "jsonrpc")}
    assert "admin.wipe" not in {op["name"] for op in policy.visible(ALICE, "jsonrpc")}
    assert policy.describe("items.hidden", "jsonrpc") is None
    assert policy.describe("items.list", "jsonrpc")["inputSchema"]["additionalProperties"] is False


async def test_hidden_and_unpermitted_operations_look_like_unknown_names():
    policy = build_policy()
    for name in ("items.hidden", "admin.wipe", "no.such.op", 42, None):
        with pytest.raises(PolicyDenied) as hidden:
            await policy.invoke("jsonrpc", name, {}, ALICE)
        assert hidden.value.code == "E_NOT_FOUND"


async def test_caller_without_any_permission_cannot_run_an_operation():
    with pytest.raises(PolicyDenied) as denied:
        await build_policy().invoke("jsonrpc", "items.list", {}, NOBODY)
    assert denied.value.code == "E_NOT_FOUND"


async def test_approval_operation_refuses_without_a_reviewer_permit_on_every_protocol():
    policy = build_policy()
    for protocol in ("jsonrpc", "a2a", "agui", "utcp"):
        with pytest.raises(PolicyDenied) as denied:
            await policy.invoke(protocol, "items.add", {"name": "x"}, ALICE)
        assert denied.value.code == "E_APPROVAL"
    with pytest.raises(PolicyDenied) as denied:
        await policy.invoke("jsonrpc", "items.add", {"name": "x"}, ALICE, approved=False)
    assert denied.value.code == "E_APPROVAL"
    assert await policy.invoke("jsonrpc", "items.add", {"name": "x"}, ALICE, approved=True) == {"added": "x"}


async def test_arguments_must_match_the_declared_contract():
    policy = build_policy()
    bad = [
        {},                                   # missing required text
        {"text": "a", "extra": 1},            # undeclared field
        {"text": 5},                          # wrong type
        {"text": "a", "count": True},         # bool is not an int here
        {"text": "a" * 4097},                 # string too long
        {"text": "a", "count": 1.5},          # float is not an int
    ]
    for arguments in bad:
        with pytest.raises(PolicyDenied) as denied:
            await policy.invoke("jsonrpc", "items.echo", arguments, READER)
        assert denied.value.code == "E_VALIDATION", arguments
    with pytest.raises(PolicyDenied) as denied:
        await policy.invoke("jsonrpc", "items.echo", ["a"], READER)
    assert denied.value.code == "E_VALIDATION"
    with pytest.raises(PolicyDenied) as denied:
        await policy.invoke("jsonrpc", "items.echo", {"text": "a", "count": float("nan")}, READER)
    assert denied.value.code == "E_VALIDATION"


async def test_arguments_and_results_are_bounded():
    policy = build_policy()
    with pytest.raises(PolicyDenied) as denied:
        await policy.invoke("jsonrpc", "items.echo", {"text": "a" * 70000}, READER)
    assert denied.value.code in ("E_VALIDATION", "E_TOO_LARGE")
    with pytest.raises(PolicyDenied) as huge:
        await policy.invoke("jsonrpc", "items.huge", {}, READER)
    assert huge.value.code == "E_TOO_LARGE"
    with pytest.raises(PolicyDenied) as not_json:
        await policy.invoke("jsonrpc", "items.notjson", {}, READER)
    assert not_json.value.code == "E_INTERNAL"


async def test_handler_errors_never_reveal_their_text():
    with pytest.raises(PolicyDenied) as failed:
        await build_policy().invoke("jsonrpc", "items.boom", {}, READER)
    assert failed.value.code == "E_INTERNAL"
    assert "hunter2" not in failed.value.message and "password" not in failed.value.message


async def test_tenant_comes_from_the_caller_not_from_the_request():
    result = await build_policy().invoke("jsonrpc", "items.list", {}, OTHER_TENANT)
    assert result["tenant"] == "red"


async def test_unknown_protocol_is_refused_by_the_adapter_api():
    with pytest.raises(ValueError):
        await build_policy().invoke("grpc", "items.list", {}, READER)


def test_policy_rejects_bad_declarations():
    async def handler(arguments, caller):
        return {}

    with pytest.raises(ValueError):
        Policy([Operation("Bad Name", handler, "x:y")])
    with pytest.raises(ValueError):
        Policy([Operation("ok.one", handler, "x:y"), Operation("ok.one", handler, "x:y")])
    with pytest.raises(ValueError):
        Policy([Operation("ok.two", handler, "x:y", expose=frozenset({"smtp"}))])
    with pytest.raises(ValueError):
        Policy([Operation("ok.three", handler, "x:y", params={"v": list})])
    with pytest.raises(ValueError):
        Policy([Operation("ok.four", handler, "x:y", params={"v": str}, required=frozenset({"w"}))])
