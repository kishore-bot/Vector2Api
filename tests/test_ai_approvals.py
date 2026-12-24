"""P-agent approvals: a paused run, approved by a reviewer, continued by its owner. Real PostgreSQL and real requests.

Rules under test: one tenant and one user per run; the approver needs its own permission and may not
approve a run of its own; an approval fits one run, step, tool and digest, works once and expires; the
original owner's current permissions are checked on continue; parallel continues or approvals let exactly
one through; a crash after an effect never runs the call again; budgets carry over the pause; a changed
declaration refuses to continue; finished runs are purged.
"""

import asyncio
import json
from datetime import UTC, datetime, timedelta

import pytest
from test_ai_agent_route import (
    ANA,
    EFFECTS,
    AgentRuns,
    Desk,
    Orders,
    Other,
    OtherRuns,
    Quick,
    QuickRuns,
    app_for,
    final,
    prepare,
    propose,
)
from test_ai_decorators import request_json
from vector2 import Caller
from vector2.ai.agent_route import AGENT_ROUTE_MARK
from vector2.ai.agent_store import AgentStore
from vector2.ai.gateway import Rejected
from vector2.config.settings import Config
from vector2.data.db import open_db


@pytest.fixture(autouse=True)
def fresh_effects():
    EFFECTS.clear()
    yield
    EFFECTS.clear()


async def get(tls, port, path, token):
    reply = await tls.get(port, path, token=token)
    return reply.status, reply.body


async def sql(database, text):
    async with open_db(Config({"database": database}).database) as db:
        rows, _ = await db._run(text, [])
        return rows


async def pause_refund(tls, port, *, token="ana", task="Refund o-1."):
    status, body = await request_json(
        tls, port, "/desk/help", {"task": task}, token=token
    )
    assert status == 200, body
    answer = json.loads(body)
    assert answer["status"] == "waiting"
    return answer["run"], answer["waiting"][0]


def setup_env(monkeypatch, tmp_path):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")


async def test_a_reviewer_approves_and_the_owner_continues_once(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database,
        [
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Refunded o-1."),
        ],
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert EFFECTS == []

        status, body = await get(tls, port, "/agent-runs/waiting", "rev")
        assert (
            status == 200 and json.loads(body)[0]["run"] == run
        )  # the reviewer sees the arguments
        assert json.loads(json.loads(body)[0]["arguments"]) == {
            "query_order": "o-1",
            "query_amount": 5,
        }

        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="ana"
            )
        )[0] == 403
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
        )
        assert status == 200, body
        assert json.loads(body) == {
            "run": run,
            "step": 1,
            "tool": "orders.refund",
            "decision": "approved",
        }
        assert EFFECTS == []  # approving runs nothing

        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 200, body
        assert json.loads(body) == {
            "status": "done",
            "text": "Refunded o-1.",
            "run": None,
            "waiting": [],
        }
        assert EFFECTS == [("o-1", 5)]

        # Finished: continuing or approving again changes nothing.
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 409
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 409
        assert EFFECTS == [("o-1", 5)]


async def test_the_approval_fits_one_run_step_and_tool(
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
                tls, port, f"/agent-runs/{run}/approve?step=2", None, token="rev"
            )
        )[0] == 409
        assert (
            await request_json(
                tls, port, f"/agent-runs/{'0' * 32}/approve?step=1", None, token="rev"
            )
        )[0] == 409
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert (
            status == 200 and json.loads(body)["status"] == "waiting"
        )  # not approved yet: still waiting
        assert EFFECTS == []


async def test_nobody_may_approve_their_own_run_by_default(
    database, tls, tmp_path, monkeypatch
):
    import test_ai_agent_route as route_tests

    setup_env(monkeypatch, tmp_path)
    self_reviewer = Caller("blue", "ana", ANA.permissions + ("agent:approve",))
    route_tests.TOKENS["self"] = self_reviewer
    try:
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
            run, _ = await pause_refund(tls, port, token="self")
            assert (
                await request_json(
                    tls, port, f"/agent-runs/{run}/approve?step=1", None, token="self"
                )
            )[0] == 409
            assert EFFECTS == []
    finally:
        route_tests.TOKENS.pop("self", None)


async def test_a_reject_stops_the_run_and_nothing_runs(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database, [propose("orders.refund", '{"query_order":"o-1","query_amount":5}')]
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/reject?step=1", None, token="rev"
        )
        assert status == 200 and json.loads(body)["decision"] == "rejected"
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 200 and json.loads(body)["status"] == "refused"
        assert EFFECTS == []
        assert json.loads((await get(tls, port, "/agent-runs/waiting", "rev"))[1]) == []


async def test_other_users_and_other_tenants_can_neither_see_nor_continue_a_run(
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
        # A colleague in the same tenant with the same permissions cannot continue the run of another user.
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="bo"
            )
        )[0] == 409
        # A reviewer of another tenant does not see the request, and cannot decide it.
        listed = json.loads((await get(tls, port, "/agent-runs/waiting", "gia"))[1])
        assert listed == []
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="gia"
            )
        )[0] == 409
        assert EFFECTS == []


async def test_an_expired_approval_cannot_be_used(database, tls, tmp_path, monkeypatch):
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
        await sql(
            database,
            "UPDATE vector2_agent.approvals SET expires_at = now() - interval '1 second'",
        )
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 409
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 409
        assert EFFECTS == []


async def test_parallel_approvals_let_exactly_one_through(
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
        first, second = await asyncio.gather(
            request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            ),
            request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            ),
        )
        assert sorted([first[0], second[0]]) == [200, 409]
        decided = await sql(
            database, "SELECT decision, decided_by FROM vector2_agent.approvals"
        )
        assert decided == [{"decision": "approved", "decided_by": "rev"}]


async def test_parallel_continues_run_the_tool_once(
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
        first, second = await asyncio.gather(
            request_json(tls, port, f"/agent-runs/{run}/continue", None, token="ana"),
            request_json(tls, port, f"/agent-runs/{run}/continue", None, token="ana"),
        )
        assert sorted([first[0], second[0]]) == [200, 409]
        assert EFFECTS == [("o-1", 5)]


async def test_a_crash_after_the_effect_is_reported_unknown_and_never_repeated(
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
    real_save = AgentStore.save_segment

    async def crash(self, *args, **kwargs):
        raise RuntimeError("simulated crash after the call, before the result is saved")

    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 200
        monkeypatch.setattr(AgentStore, "save_segment", crash)
        status, _ = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 500
        assert EFFECTS == [("o-1", 5)]
        monkeypatch.setattr(AgentStore, "save_segment", real_save)
        # The lease of the crashed request runs out. The run must now say the outcome is unknown.
        await sql(
            database,
            "UPDATE vector2_agent.runs SET lease_until = now() - interval '1 second'",
        )
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 200, body
        assert json.loads(body)["status"] == "unknown"
        assert EFFECTS == [("o-1", 5)]
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 409
    state = await sql(database, "SELECT state, in_flight FROM vector2_agent.runs")
    assert state == [{"state": "unknown", "in_flight": None}]


async def test_budgets_are_kept_over_the_pause(database, tls, tmp_path, monkeypatch):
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
        stored = await sql(
            database,
            "SELECT steps_left, tool_calls_left, tokens_left FROM vector2_agent.runs",
        )
        # The planner used one of 12 steps; the proposed call takes one of 8 tool calls.
        assert stored[0]["steps_left"] == 11 and stored[0]["tool_calls_left"] == 7
        assert 0 < stored[0]["tokens_left"] <= 65536
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 200
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 200
    assert EFFECTS == [("o-1", 5)]


async def test_a_changed_declaration_refuses_to_continue(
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
    route = getattr(Desk.help, AGENT_ROUTE_MARK)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 200
        original = route.instruction
        route.instruction = original + " Changed after the pause."
        try:
            status, body = await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        finally:
            route.instruction = original
        assert status == 409 and "changed" in body
    assert EFFECTS == []
    assert await sql(database, "SELECT state FROM vector2_agent.runs") == [
        {"state": "refused"}
    ]


async def test_the_store_lets_only_another_user_decide_unless_self_approval_is_allowed(
    database,
):
    from test_ai_agent_route import migrate_agent
    from test_ai_ledger import migrate

    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        await migrate_agent(db)
        store = AgentStore(db)
        expires = datetime.now(UTC) + timedelta(hours=1)
        await store.pause(
            "blue",
            "ana",
            "a" * 32,
            None,
            new=True,
            task="t",
            agent="desk_help",
            fingerprint="f" * 64,
            observations="[]",
            pending="{}",
            steps_left=5,
            tool_calls_left=3,
            tokens_left=100,
            segment=1,
            approval={
                "step": 1,
                "tool": "orders.refund",
                "digest": "d" * 64,
                "arguments": "{}",
                "lifetime": 3600,
            },
            expires_seconds=3600,
        )
        with pytest.raises(Exception, match="decided, expired"):
            await store.decide(
                "blue",
                "ana",
                "desk_help",
                "a" * 32,
                1,
                decision="approved",
                allow_self=False,
            )
        row = await store.decide(
            "blue",
            "ana",
            "desk_help",
            "a" * 32,
            1,
            decision="approved",
            allow_self=True,
        )
        assert row.decided_by == "ana" and expires is not None


async def test_finished_runs_are_purged_with_their_approvals(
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
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/continue", None, token="ana"
            )
        )[0] == 200
    async with open_db(Config({"database": database}).database) as db:
        store = AgentStore(db)
        later = datetime.now(UTC) + timedelta(days=1)
        assert await store.purge_runs("blue", "ana", before=later, limit=10) == 1
        assert await store.purge_runs("blue", "ana", before=later, limit=10) == 0
    assert await sql(database, "SELECT count(*) AS n FROM vector2_agent.approvals") == [
        {"n": 0}
    ]


async def test_an_approver_of_one_agent_cannot_decide_the_calls_of_another(
    database, tls, tmp_path, monkeypatch
):
    """DEE holds the approver permission of both agents, and may still decide only its own agent's calls."""
    setup_env(monkeypatch, tmp_path)
    await prepare(
        database,
        [
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Done."),
        ],
    )
    app = app_for(database, Orders, Desk, AgentRuns, Other, OtherRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        status, body = await request_json(
            tls, port, "/other/help", {"task": "Refund o-1."}, token="ana"
        )
        assert status == 200, body
        answer = json.loads(body)
        assert answer["status"] == "waiting"
        run = answer["run"]

        status, body = await get(tls, port, "/agent-runs/waiting", "dee")
        assert status == 200 and json.loads(body) == []
        status, _ = await request_json(
            tls, port, f"/agent-runs/{run}/approve?step=1", None, token="dee"
        )
        assert status == 409  # the other agent's call is not this agent's to decide

        status, body = await get(tls, port, "/other-runs/waiting", "dee")
        assert status == 200 and json.loads(body)[0]["run"] == run
        status, _ = await request_json(
            tls, port, f"/other-runs/{run}/approve?step=1", None, token="dee"
        )
        assert status == 200
        status, body = await request_json(
            tls, port, f"/other-runs/{run}/continue", None, token="ana"
        )
        assert status == 200, body
        assert json.loads(body)["status"] == "done"

        status, body = await get(tls, port, f"/agent-runs/audit?run={run}", "dee")
        assert status == 200 and json.loads(body) == []
        status, body = await get(tls, port, f"/other-runs/audit?run={run}", "dee")
        assert status == 200 and len(json.loads(body)) == 3
    assert EFFECTS == [("o-1", 5)]


async def test_an_approved_call_that_outlives_the_route_deadline_ends_unknown(
    database, tls, tmp_path, monkeypatch
):
    from time import monotonic

    from vector2.ai.agent_local import LocalTools

    setup_env(monkeypatch, tmp_path)
    brain = await prepare(
        database,
        [
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Never."),
        ],
    )

    async def slow(self, name, arguments, caller, *, key=None):
        await asyncio.sleep(10)

    monkeypatch.setattr(LocalTools, "call", slow)
    app = app_for(database, Orders, Quick, QuickRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        status, body = await request_json(
            tls, port, "/quick/help", {"task": "Refund o-1."}, token="ana"
        )
        run = json.loads(body)["run"]
        status, _ = await request_json(
            tls, port, f"/quick-runs/{run}/approve?step=1", None, token="rev"
        )
        assert status == 200
        started = monotonic()
        status, body = await request_json(
            tls, port, f"/quick-runs/{run}/continue", None, token="ana"
        )
        took = monotonic() - started
    assert status == 200 and json.loads(body)["status"] == "unknown"
    assert (
        took < 8
    )  # the 1-second route deadline bounds the approved call, not the 10 seconds it sleeps
    assert len(brain.seen) == 1  # the run is never planned again


async def test_a_running_run_with_an_open_call_gets_an_unknown_row_for_it(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    brain = await prepare(
        database,
        [
            propose("orders.refund", '{"query_order":"o-1","query_amount":5}'),
            final("Done."),
        ],
    )
    app = app_for(database, Orders, Desk, AgentRuns)
    real_save = AgentStore.save_segment

    async def crash(self, *args, **kwargs):
        raise RuntimeError("simulated crash after the call, before the result is saved")

    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        assert (
            await request_json(
                tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev"
            )
        )[0] == 200
        monkeypatch.setattr(AgentStore, "save_segment", crash)
        status, _ = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 500
        monkeypatch.setattr(AgentStore, "save_segment", real_save)
        # A second call was proposed in the same segment and never got its outcome.
        await sql(
            database,
            "INSERT INTO vector2_agent.audit (tenant, actor, run, step, agent, tool, digest, outcome) "
            f"VALUES ('blue', 'ana', '{run}', 2, 'desk_help', 'orders.recent', '{'a' * 64}', 'proposed')",
        )
        await sql(
            database,
            "UPDATE vector2_agent.runs SET lease_until = now() - interval '1 second'",
        )
        planned = len(brain.seen)
        status, body = await request_json(
            tls, port, f"/agent-runs/{run}/continue", None, token="ana"
        )
        assert status == 200 and json.loads(body)["status"] == "unknown"
    assert len(brain.seen) == planned  # never planned again
    rows = await sql(
        database,
        f"SELECT step, outcome FROM vector2_agent.audit WHERE run = '{run}' ORDER BY seq",
    )
    assert [(row["step"], row["outcome"]) for row in rows][-1] == (2, "unknown")
    assert sum(1 for row in rows if row["outcome"] == "unknown") == 1


def broken(tools, messages):
    """A planner step at which the provider refuses the call."""
    raise Rejected


async def _state(database):
    return (await sql(database, "SELECT state FROM vector2_agent.runs"))[0]["state"]


async def _outcomes(database):
    rows = await sql(database, "SELECT outcome FROM vector2_agent.audit ORDER BY seq")
    return [row["outcome"] for row in rows]


async def test_a_provider_error_after_the_approved_call_ends_the_run_at_once(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    refund = propose("orders.refund", '{"query_order":"o-1","query_amount":5}')
    await prepare(database, [refund, broken])
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        await request_json(tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev")
        status, _ = await request_json(tls, port, f"/agent-runs/{run}/continue", None, token="ana")
        assert status == 503
        assert await _state(database) == "refused"
        status, _ = await request_json(tls, port, f"/agent-runs/{run}/continue", None, token="ana")
        assert status == 409
    assert EFFECTS == [("o-1", 5)]
    assert await _outcomes(database) == ["proposed", "approved", "executed"]


async def test_a_step_limit_in_a_continued_run_ends_it_at_once(
    database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    refund = propose("orders.refund", '{"query_order":"o-1","query_amount":5}')
    await prepare(database, [refund, *[propose("orders.recent", "{}")] * 20])
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        run, _ = await pause_refund(tls, port)
        await request_json(tls, port, f"/agent-runs/{run}/approve?step=1", None, token="rev")
        status, _ = await request_json(tls, port, f"/agent-runs/{run}/continue", None, token="ana")
        assert status >= 400
        assert await _state(database) == "refused"
    assert EFFECTS == [("o-1", 5)]


async def test_a_cancel_during_the_approved_call_ends_the_run_unknown(
    database, tls, tmp_path, monkeypatch
):
    from vector2.ai.agent_local import LocalTools
    from vector2.ai.agent_route import continue_run

    setup_env(monkeypatch, tmp_path)
    await prepare(database, [propose("orders.refund", '{"query_order":"o-1","query_amount":5}')])
    app = app_for(database, Orders, Desk, AgentRuns)
    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        run, _ = await pause_refund(tls, server.port)
        await request_json(tls, server.port, f"/agent-runs/{run}/approve?step=1", None, token="rev")

    started = asyncio.Event()

    async def slow(self, name, arguments, caller, *, key=None):
        started.set()
        await asyncio.sleep(30)

    monkeypatch.setattr(LocalTools, "call", slow)
    async with open_db(Config({"database": database}).database) as db:
        task = asyncio.create_task(
            continue_run(getattr(Desk.help, AGENT_ROUTE_MARK), run, ANA, None, AgentStore(db))
        )
        await started.wait()
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
    assert await _state(database) == "unknown"
    assert await _outcomes(database) == ["proposed", "approved", "unknown"]
