"""Audit log: hash chain, per-tenant sequence, permission, tampering. Real PostgreSQL."""

import asyncio

import pytest

from vector2.config.settings import Config
from vector2.core.errors import Conflict, Forbidden, Invalid
from vector2.core.middleware import Call, Outcome
from vector2.core.unit import Caller
from vector2.data import audit
from vector2.data.audit import AuditEntry, AuditRow, GENESIS, digest_of
from vector2.data.db import open_db

READER = Caller(tenant="acme", user_id="admin-1", permissions=("audit:read",))


def test_digest_is_fixed_for_the_same_row_and_changes_with_any_field():
    base = ("0" * 64, 1, "acme", "2026-01-01T00:00:00.000000+00:00", "u-1", "order.cancel", "order:1", "{}")
    assert digest_of(*base) == digest_of(*base)
    assert len(digest_of(*base)) == 64
    for position, value in ((0, "1" * 64), (1, 2), (2, "beta"), (3, "2026-01-02T00:00:00.000000+00:00"),
                            (4, "u-2"), (5, "order.ship"), (6, "order:2"), (7, '{"a":1}')):
        changed = list(base)
        changed[position] = value
        assert digest_of(*changed) != digest_of(*base)
    assert GENESIS == "0" * 64


async def test_chain_is_intact_and_counted_per_tenant(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        first = await audit.record(db, tenant="acme", actor="u-1", action="order.cancel",
                                   target="order:42", detail={"reason": "duplicate"})
        second = await audit.record(db, tenant="acme", actor="u-2", action="order.ship")
        other = await audit.record(db, tenant="beta", actor="u-9", action="order.cancel")
        assert (first.seq, second.seq, other.seq) == (1, 2, 1)
        assert second.digest != first.digest
        assert await audit.verify(db, "acme") is None
        assert await audit.verify(db, "acme", head=second.digest) is None
        assert await audit.verify(db, "beta") is None
        assert await audit.verify(db, "empty") is None


async def test_changed_row_is_found_and_so_is_a_forged_chain(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        first = await audit.record(db, tenant="acme", actor="u-1", action="a")
        second = await audit.record(db, tenant="acme", actor="u-2", action="b")
        await audit.record(db, tenant="acme", actor="u-3", action="c")

        # A plain edit breaks the row itself.
        await db.sql(t"UPDATE audit_rows SET actor = 'intruder' WHERE tenant = 'acme' AND seq = 2")
        assert await audit.verify(db, "acme") == 2

        # Someone who rewrites the row and recomputes its digest still breaks the next row.
        forged = digest_of(first.digest, 2, "acme", second.at, "intruder", "b", "", "{}")
        await db.sql(t"UPDATE audit_rows SET digest = {forged} WHERE tenant = 'acme' AND seq = 2")
        assert await audit.verify(db, "acme") == 3


async def test_removed_last_row_is_found_with_the_saved_head(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        await audit.record(db, tenant="acme", actor="u-1", action="a")
        await audit.record(db, tenant="acme", actor="u-2", action="b")
        third = await audit.record(db, tenant="acme", actor="u-3", action="c")
        await db.sql(t"DELETE FROM audit_rows WHERE tenant = 'acme' AND seq = 3")
        # The chain without the head still links up, so only the saved head shows the loss.
        assert await audit.verify(db, "acme") is None
        assert await audit.verify(db, "acme", head=third.digest) == 2


async def test_reading_needs_audit_read_and_stays_in_the_tenant(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        await audit.record(db, tenant="acme", actor="u-1", action="a")
        await audit.record(db, tenant="acme", actor="u-2", action="b")
        await audit.record(db, tenant="beta", actor="u-3", action="c")

        with pytest.raises(Forbidden):
            await audit.entries(db, Caller(tenant="acme", user_id="u-1"))
        with pytest.raises(Forbidden):
            await audit.entries(db, None)

        rows = await audit.entries(db, READER, limit=1)
        assert [(row.tenant, row.seq) for row in rows] == [("acme", 1)]
        rest = await audit.entries(db, READER, after_seq=1)
        assert [row.action for row in rest] == ["b"]
        assert all(isinstance(row, AuditEntry) for row in rest)
        with pytest.raises(Invalid):
            await audit.entries(db, READER, limit=0)


async def test_bad_input_is_refused_before_it_is_stored(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        with pytest.raises(Invalid):
            await audit.record(db, tenant="", actor="u-1", action="a")
        with pytest.raises(Invalid):
            await audit.record(db, tenant="acme", actor="u-1", action="a", detail={"x": object()})
        with pytest.raises(Invalid):
            await audit.record(db, tenant="acme", actor="u-1", action="a", detail={"x": "y" * 9000})
        assert await audit.verify(db, "acme") is None
        assert await db.count(AuditRow) == 0


async def test_simultaneous_writers_keep_the_chain_whole(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuditRow)
        results = await asyncio.gather(
            *(audit.record(db, tenant="acme", actor=f"u-{n}", action="a") for n in range(6)),
            return_exceptions=True,
        )
        written = [r for r in results if isinstance(r, AuditEntry)]
        assert len(written) == 6  # retries let every writer finish
        refused = [r for r in results if isinstance(r, Conflict)]
        assert len(written) + len(refused) == 6
        assert await audit.verify(db, "acme") is None
        assert await db.count(AuditRow) == len(written)


async def test_audited_hook_records_only_named_successful_calls_with_a_caller():
    seen = []

    async def sink(event):
        seen.append(event)

    hook = audit.audited(sink, ["Orders.cancel"]).hook
    await hook(Call("Orders.cancel", Caller(tenant="acme", user_id="member-1")), Outcome(result=1))
    await hook(Call("Orders.cancel", Caller(tenant="acme", user_id="member-1")), Outcome(error=Invalid("no")))
    await hook(Call("Orders.get", Caller(tenant="acme", user_id="member-1")), Outcome(result=1))
    await hook(Call("Orders.cancel", None), Outcome(result=1))
    assert [(event["action"], event["actor"], event["tenant"]) for event in seen] == [
        ("Orders.cancel", "member-1", "acme"),
    ]
    with pytest.raises(Invalid):
        audit.audited(sink, [])
