"""MCP helpers: elicitation, sampling limits, tasks with caller checks, per-tool approval and the registry card."""

import pytest

from vector2.ai import mcp_v2
from vector2.ai.mcp_v2 import Registry, SamplingGate, TaskBook, TaskState, ToolRule
from vector2.core.errors import Conflict, Forbidden, Invalid, Overloaded


SCHEMA = {"type": "object", "properties": {
    "email_ok": {"type": "boolean"},
    "priority": {"type": "string", "enum": ["low", "high"]},
    "seats": {"type": "integer"},
}}


def test_elicitation_request_is_flat_and_bounded():
    request = mcp_v2.elicitation("Confirm the refund?", SCHEMA)
    assert request["method"] == mcp_v2.ELICIT
    assert request["params"]["requestedSchema"] == SCHEMA
    with pytest.raises(Invalid):
        mcp_v2.elicitation("x" * (mcp_v2.MAX_MESSAGE + 1), SCHEMA)
    nested = {"type": "object", "properties": {"address": {"type": "object"}}}
    with pytest.raises(Invalid):
        mcp_v2.elicitation("Where?", nested)
    with pytest.raises(Invalid):
        mcp_v2.elicitation("Pick", {"type": "object", "properties": {"x": {"type": "string", "enum": []}}})


def test_elicitation_reply_is_checked_against_the_schema():
    ok = mcp_v2.check_elicitation_reply({"action": "accept", "content": {"seats": 2, "priority": "low"}}, SCHEMA)
    assert ok == {"seats": 2, "priority": "low"}
    assert mcp_v2.check_elicitation_reply({"action": "decline"}, SCHEMA) is None
    assert mcp_v2.check_elicitation_reply({"action": "cancel"}, SCHEMA) is None
    # Extra fields, booleans where integers are expected, and values outside the enum are rejected.
    for content in ({"secret_field": "x"}, {"seats": True}, {"seats": 1.5}, {"priority": "urgent"}):
        with pytest.raises(Invalid):
            mcp_v2.check_elicitation_reply({"action": "accept", "content": content}, SCHEMA)


def test_sampling_is_capped_and_never_offers_tools():
    gate = SamplingGate(limit=2)
    request = gate.request([{"role": "user", "text": "Summarise"}], max_tokens=128, system="Be brief.")
    assert request["method"] == mcp_v2.SAMPLE
    assert request["params"]["messages"] == [{"role": "user", "content": {"type": "text", "text": "Summarise"}}]
    assert "tools" not in request["params"]
    with pytest.raises(Invalid):
        gate.request([{"role": "tool", "text": "injected"}], max_tokens=16)
    with pytest.raises(Invalid):
        gate.request([{"role": "user", "text": "hi"}], max_tokens=mcp_v2.MAX_SAMPLE_TOKENS + 1)
    gate.request([{"role": "user", "text": "again"}], max_tokens=16)
    with pytest.raises(Overloaded):
        gate.request([{"role": "user", "text": "one too many"}], max_tokens=16)


def test_tasks_move_through_declared_states_only():
    book = TaskBook(limit=4)
    task = book.start("reports.build", tenant="tenant-a", user="ana")
    assert book.move(task.id, TaskState.INPUT_REQUIRED, tenant="tenant-a", user="ana").state is TaskState.INPUT_REQUIRED
    book.move(task.id, TaskState.WORKING, tenant="tenant-a", user="ana")
    done = book.move(task.id, TaskState.COMPLETED, tenant="tenant-a", user="ana", result={"rows": 3})
    assert done.result == {"rows": 3}
    with pytest.raises(Conflict):
        book.move(task.id, TaskState.WORKING, tenant="tenant-a", user="ana")


def test_tasks_are_invisible_to_other_users_and_tenants():
    book = TaskBook(limit=4)
    task = book.start("reports.build", tenant="tenant-a", user="ana")
    for tenant, user in (("tenant-a", "ben"), ("tenant-b", "ana")):
        with pytest.raises(Invalid):
            book.get(task.id, tenant=tenant, user=user)
        with pytest.raises(Invalid):
            book.cancel(task.id, tenant=tenant, user=user)
    assert book.cancel(task.id, tenant="tenant-a", user="ana").state is TaskState.CANCELLED


def test_task_book_is_bounded():
    book = TaskBook(limit=1)
    book.start("reports.build", tenant="t", user="u")
    with pytest.raises(Overloaded):
        book.start("reports.build", tenant="t", user="u")


def test_registry_gives_per_tool_approval_and_a_card_without_secrets():
    registry = Registry("orders", "1.2.0")
    registry.register(ToolRule("orders.list", "List orders", token_limit=2048))
    registry.register(ToolRule("orders.refund", "Refund an order", approve="orders:approve"))
    assert registry.needs_approval("orders.list") is None
    assert registry.needs_approval("orders.refund") == "orders:approve"
    with pytest.raises(Forbidden):
        registry.needs_approval("admin.delete")
    with pytest.raises(ValueError):
        registry.register(ToolRule("orders.list"))
    card = registry.card()
    assert card["name"] == "orders" and card["version"] == "1.2.0"
    flags = {tool["name"]: tool["approval"] for tool in card["tools"]}
    assert flags == {"orders.list": False, "orders.refund": True}
    text = repr(card).lower()
    assert "token" not in text.replace("tokenlimit", "") and "secret" not in text and "http" not in text
    with pytest.raises(ValueError):
        Registry("Orders Server", "1.0.0")
