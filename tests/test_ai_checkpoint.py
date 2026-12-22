"""Checkpoint threads are scoped to the caller. The scope logic runs alone; the LangGraph tests need the agents extra.

A fake saver stands in for PostgreSQL, so no database runs here.
"""

from types import SimpleNamespace

import pytest

from vector2.ai.checkpoint import Scope, scoped
from vector2.core.errors import Forbidden, Invalid


def as_user(monkeypatch, tenant, user):
    who = SimpleNamespace(tenant=tenant, user_id=user, permissions=())
    monkeypatch.setattr("vector2.ai.checkpoint.caller", lambda: who)
    monkeypatch.setattr("vector2.ai.memory.caller", lambda: who)


class FakeSaver:
    serde = None

    def __init__(self):
        self.seen = []

    async def aget_tuple(self, config):
        self.seen.append(config)
        return "tuple"

    async def setup(self):
        self.seen.append("setup")

    async def alist(self, config, *, filter=None, before=None, limit=None):
        self.seen.append(config)
        yield "item"


async def test_the_same_thread_name_gives_different_ids_for_different_users(monkeypatch):
    scope = Scope()
    as_user(monkeypatch, "acme", "alice")
    alice = scope.config("support")
    as_user(monkeypatch, "acme", "bob")
    bob = scope.config("support")
    assert alice["configurable"]["thread_id"] != bob["configurable"]["thread_id"]


async def test_a_thread_issued_to_the_caller_passes_the_check(monkeypatch):
    scope = Scope()
    as_user(monkeypatch, "acme", "alice")
    config = scope.config("support")
    assert scope.check(config) == config


async def test_another_users_thread_id_is_refused(monkeypatch):
    scope = Scope()
    as_user(monkeypatch, "acme", "alice")
    alice_config = scope.config("support")
    as_user(monkeypatch, "acme", "bob")
    with pytest.raises(Forbidden):
        scope.check(alice_config)


async def test_a_caller_supplied_thread_id_is_refused(monkeypatch):
    scope = Scope()
    as_user(monkeypatch, "acme", "alice")
    with pytest.raises(Forbidden):
        scope.check({"configurable": {"thread_id": "my-own-id"}})
    with pytest.raises(Forbidden):
        scope.check({"configurable": {"thread_id": "thread-" + "a" * 48}})
    with pytest.raises(Forbidden):
        scope.check(None)


async def test_thread_names_are_checked_before_an_id_is_issued(monkeypatch):
    scope = Scope()
    as_user(monkeypatch, "acme", "alice")
    with pytest.raises(Invalid):
        scope.config("has spaces and /slashes")


async def test_a_full_scope_refuses_new_threads(monkeypatch):
    from vector2.core.errors import Overloaded

    scope = Scope(max_issued=1)
    as_user(monkeypatch, "acme", "alice")
    scope.config("one")
    with pytest.raises(Overloaded):
        scope.config("two")


async def test_the_langgraph_wrapper_forwards_scoped_calls_and_refuses_others(monkeypatch):
    pytest.importorskip("langgraph.checkpoint.base")
    saver = FakeSaver()
    checkpoints = scoped(saver)
    as_user(monkeypatch, "acme", "alice")
    config = checkpoints.config("support")
    assert await checkpoints.aget_tuple(config) == "tuple"
    assert saver.seen[-1]["configurable"]["thread_id"] == config["configurable"]["thread_id"]
    with pytest.raises(Forbidden):
        await checkpoints.aget_tuple({"configurable": {"thread_id": "my-own-id"}})
    with pytest.raises(Forbidden):
        async for _ in checkpoints.alist(None):
            pass
    with pytest.raises(Forbidden):
        checkpoints.get_tuple(config)


async def test_a_real_langgraph_graph_runs_on_a_scoped_in_memory_saver(monkeypatch):
    pytest.importorskip("langgraph.graph")
    from typing import TypedDict

    from langgraph.checkpoint.memory import InMemorySaver
    from langgraph.graph import END, START, StateGraph

    class State(TypedDict):
        n: int

    async def bump(state):
        return {"n": state["n"] + 1}

    builder = StateGraph(State)
    builder.add_node("bump", bump)
    builder.add_edge(START, "bump")
    builder.add_edge("bump", END)
    checkpoints = scoped(InMemorySaver())
    graph = builder.compile(checkpointer=checkpoints)
    as_user(monkeypatch, "acme", "alice")
    result = await graph.ainvoke({"n": 1}, config=checkpoints.config("t1"))
    assert result["n"] == 2
