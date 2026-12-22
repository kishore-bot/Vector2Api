"""Checkpoint threads are scoped to the caller. A fake saver stands in for PostgreSQL, so no database runs here."""

from types import SimpleNamespace

import pytest

from vector2.ai.checkpoint import ScopedCheckpoints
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
    checkpoints = ScopedCheckpoints(FakeSaver())
    as_user(monkeypatch, "acme", "alice")
    alice = checkpoints.config("support")
    as_user(monkeypatch, "acme", "bob")
    bob = checkpoints.config("support")
    assert alice["configurable"]["thread_id"] != bob["configurable"]["thread_id"]


async def test_a_thread_issued_to_the_caller_reaches_the_saver(monkeypatch):
    saver = FakeSaver()
    checkpoints = ScopedCheckpoints(saver)
    as_user(monkeypatch, "acme", "alice")
    config = checkpoints.config("support")
    assert await checkpoints.aget_tuple(config) == "tuple"
    assert saver.seen[-1]["configurable"]["thread_id"] == config["configurable"]["thread_id"]


async def test_another_users_thread_id_is_refused(monkeypatch):
    checkpoints = ScopedCheckpoints(FakeSaver())
    as_user(monkeypatch, "acme", "alice")
    alice_config = checkpoints.config("support")
    as_user(monkeypatch, "acme", "bob")
    with pytest.raises(Forbidden):
        await checkpoints.aget_tuple(alice_config)


async def test_a_caller_supplied_thread_id_is_refused(monkeypatch):
    checkpoints = ScopedCheckpoints(FakeSaver())
    as_user(monkeypatch, "acme", "alice")
    with pytest.raises(Forbidden):
        await checkpoints.aget_tuple({"configurable": {"thread_id": "my-own-id"}})
    with pytest.raises(Forbidden):
        await checkpoints.aget_tuple({"configurable": {"thread_id": "thread-" + "a" * 48}})


async def test_listing_without_a_scoped_config_is_refused(monkeypatch):
    checkpoints = ScopedCheckpoints(FakeSaver())
    as_user(monkeypatch, "acme", "alice")
    with pytest.raises(Forbidden):
        async for _ in checkpoints.alist(None):
            pass


async def test_thread_names_are_checked_before_an_id_is_issued(monkeypatch):
    checkpoints = ScopedCheckpoints(FakeSaver())
    as_user(monkeypatch, "acme", "alice")
    with pytest.raises(Invalid):
        checkpoints.config("has spaces and /slashes")
