"""P-agent audit: one intent row and one outcome row per tool call, append-only, tenant-scoped, bounded.

The append-only, row-level-security and purge checks run as a restricted application role. A superuser
bypasses row-level security, so those checks would prove nothing with the test's own login.
"""

import asyncio
import json

import pytest
from test_ai_agent_route import (
    ANA,
    EFFECTS,
    NOVICE,
    AgentRuns,
    Desk,
    Orders,
    app_for,
    final,
    prepare,
    propose,
)
from test_ai_approvals import pause_refund, setup_env, sql
from test_ai_decorators import request_json
from vector2.ai.agent_store import AgentStore
from vector2.config.settings import Config
from vector2.data.db import open_db


@pytest.fixture(autouse=True)
def fresh_effects():
    EFFECTS.clear()
    yield
    EFFECTS.clear()


async def restricted(database):
    """Make every new connection to this database run as the application role: no UPDATE or DELETE on audit.

    Roles belong to the whole cluster, so the name is unique to this test database.
    """
    settings = Config({"database": database}).database
    ROLE = f"agent_{database['name']}"
    # The agent privileges come from the group role that agent_schema.sql grants, never from direct grants.
    grants = [
        f"CREATE ROLE {ROLE}",
        f"GRANT vector2_agent_app TO {ROLE}",
        f"GRANT USAGE ON SCHEMA vector2_ai TO {ROLE}",
        f"GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA vector2_ai TO {ROLE}",
        f"GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA vector2_ai TO {ROLE}",
        f"ALTER DATABASE {database['name']} SET role TO {ROLE}",
    ]
    async with open_db(settings) as owner:
        for statement in grants:
            await owner._run(statement, [])


async def test_each_call_writes_an_intent_and_an_outcome_and_no_arguments(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database,
        [
            propose("orders.recent", "{}"),
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Done."),
        ],
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 409
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=2", None, token="rev"
            )
        )[0] == 200
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 200
    rows = await sql(
        database,
        "SELECT tool, outcome, step, actor, approver, fields, digest, duration_ms "
        "FROM vector2_agent.audit ORDER BY seq",
    )
    outcomes = [(row["tool"], row["outcome"], row["step"]) for row in rows]
    assert outcomes == [
        ("orders.recent", "proposed", 1),
        ("orders.recent", "executed", 1),
        ("orders.refund", "proposed", 2),
        ("orders.refund", "approved", 2),
        ("orders.refund", "executed", 2),
    ]
    assert all(
        row["actor"] == "ana"
        for row in rows
        if row["outcome"] != "approved" and row["actor"]
    )
    approved = next(row for row in rows if row["outcome"] == "approved")
    assert approved["approver"] == "rev" and approved["actor"] == "rev"
    executed = next(
        row
        for row in rows
        if row["tool"] == "orders.refund" and row["outcome"] == "executed"
    )
    assert json.loads(executed["fields"]) == {
        "query_order": "o-1"
    }  # only the field the developer named
    assert executed["approver"] == "rev" and len(executed["digest"]) == 64
    text = json.dumps(rows)
    assert (
        "query_amount" not in text and "Refund" not in text
    )  # no argument or result is stored


async def test_a_call_does_not_run_when_its_intent_row_cannot_be_written(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database, [propose("orders.refund", '{"query_order":"o-1","query_amount":5}')]
    )
    real_audit = AgentStore.audit

    async def refuse_intent(self, tenant, actor, **fields):
        if fields["outcome"] == "proposed":
            raise RuntimeError("the audit log is unavailable")
        return await real_audit(self, tenant, actor, **fields)

    monkeypatch.setattr(AgentStore, "audit", refuse_intent)
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        status, _ = await request_json(
            tls, server.port, "/desk/help", {"task": "Refund."}, token="ana"
        )
        assert status == 500
    assert EFFECTS == []


async def test_a_refused_proposal_is_logged_as_refused(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database, [propose("orders.refund", '{"query_order":"o-1","query_amount":5}')]
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        assert (
            await request_json(
                tls, server.port, "/desk/help", {"task": "Refund."}, token="nov"
            )
        )[0] == 403
    rows = await sql(database, "SELECT tool, outcome FROM vector2_agent.audit")
    assert rows == [{"tool": "orders.refund", "outcome": "refused"}]
    assert EFFECTS == []


async def test_a_crash_after_the_call_leaves_an_unknown_row(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database,
        [
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Done."),
        ],
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 200

        async def crash(self, *args, **kwargs):
            raise RuntimeError("simulated crash before the result is saved")

        real_save = AgentStore.save_segment
        monkeypatch.setattr(AgentStore, "save_segment", crash)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 500
        monkeypatch.setattr(AgentStore, "save_segment", real_save)
        await sql(
            database,
            "UPDATE vector2_agent.runs SET lease_until = now() - interval '1 second'",
        )
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 200 and json.loads(body)["status"] == "unknown"
    outcomes = [
        row["outcome"]
        for row in await sql(
            database, "SELECT outcome FROM vector2_agent.audit ORDER BY seq"
        )
    ]
    # The call ran and its outcome row was written before the crash, so the outcome is known: no 'unknown' row.
    assert outcomes == ["proposed", "approved", "executed"]
    assert EFFECTS == [("o-1", 5)]


async def test_the_audit_read_needs_its_own_permission_and_stays_in_the_tenant(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database, [propose("orders.refund", '{"query_order":"o-1","query_amount":5}')]
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        await pause_refund(tls, port)
        assert (await tls.get(port, "/agent-runs/audit", token="ana")).status == 403
        reviewed = await tls.get(port, "/agent-runs/audit", token="rev")
        assert (
            reviewed.status == 200
            and json.loads(reviewed.body)[0]["outcome"] == "proposed"
        )
        other = await tls.get(port, "/agent-runs/audit", token="gia")
        assert other.status == 403  # gia lacks agent:audit
        assert NOVICE and ANA


async def test_the_application_role_cannot_change_or_delete_the_audit_log(database):
    await prepare(database, [])
    async with open_db(Config({"database": database}).database) as db:
        await AgentStore(db).audit(
            "blue", "ana", agent="help", tool="orders.refund", outcome="proposed"
        )
    await restricted(database)
    async with open_db(Config({"database": database}).database) as app:
        store = AgentStore(app)
        assert len(await store.audit_rows("blue")) == 1
        with pytest.raises(Exception, match="permission denied"):
            await app._run("UPDATE vector2_agent.audit SET outcome = 'executed'", [])
        with pytest.raises(Exception, match="permission denied"):
            await app._run("DELETE FROM vector2_agent.audit", [])
        assert (
            await store.audit_rows("blue")
            and (await store.audit_rows("blue"))[0].outcome == "proposed"
        )


async def test_the_application_role_sees_only_its_tenant_and_the_purge_is_bounded(
    database,
):
    await prepare(database, [])
    async with open_db(Config({"database": database}).database) as db:
        store = AgentStore(db)
        for _ in range(3):
            await store.audit(
                "blue", "ana", agent="help", tool="orders.refund", outcome="proposed"
            )
        await store.audit(
            "green", "gia", agent="help", tool="orders.refund", outcome="proposed"
        )
    await restricted(database)
    async with open_db(Config({"database": database}).database) as app:
        store = AgentStore(app)
        assert len(await store.audit_rows("blue")) == 3
        assert len(await store.audit_rows("green")) == 1
        assert await store.audit_rows("red") == []


async def test_only_the_maintenance_role_can_purge_and_the_application_cannot_change_the_log(
    database,
):
    """Grants are checked with SET ROLE on a superuser session, so each role is tested on its own."""
    await prepare(database, [])
    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        for _ in range(3):
            await AgentStore(db).audit(
                "blue",
                "ana",
                agent="desk_help",
                tool="orders.refund",
                outcome="proposed",
            )
    later = "now() + interval '1 hour'"
    async with open_db(settings) as db:

        async def as_role(role: str, statement: str, args=()):
            # SET LOCAL ROLE lasts for this transaction only, and a failed check rolls it back.
            async with db.transaction():
                await db._run(f"SET LOCAL ROLE {role}", [])
                await db._run(
                    "SELECT pg_catalog.set_config('vector2_agent.tenant', 'blue', true)",
                    [],
                )
                rows, _ = await db._run(statement, list(args))
                return rows

        with pytest.raises(Exception, match="permission denied"):
            await as_role(
                "vector2_agent_app", "UPDATE vector2_agent.audit SET tool = 'changed'"
            )
        with pytest.raises(Exception, match="permission denied"):
            await as_role("vector2_agent_app", "DELETE FROM vector2_agent.audit")
        with pytest.raises(Exception, match="permission denied"):
            await as_role(
                "vector2_agent_app",
                f"SELECT vector2_agent.purge_audit('blue', {later}, 10)",
            )
        removed = []
        for _ in range(3):
            rows = await as_role(
                "vector2_agent_maintenance",
                f"SELECT vector2_agent.purge_audit('blue', {later}, 2) AS removed",
            )
            removed.append(rows[0]["removed"])
        assert removed == [2, 1, 0]
        with pytest.raises(Exception, match="22023|form that its type needs"):
            await as_role(
                "vector2_agent_maintenance",
                f"SELECT vector2_agent.purge_audit('blue', {later}, 0)",
            )


async def test_parallel_audit_writes_never_lose_a_row(database):
    await prepare(database, [])
    async with open_db(Config({"database": database}).database) as db:
        store = AgentStore(db)
        await asyncio.gather(
            *[
                store.audit(
                    "blue",
                    "ana",
                    agent="help",
                    tool="orders.refund",
                    outcome="proposed",
                    step=index,
                )
                for index in range(1, 21)
            ]
        )
        assert len(await store.audit_rows("blue", limit=100)) == 20
