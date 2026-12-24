"""Usage report, the 0.2.0 to v2 ledger upgrade, and spend warnings, with real PostgreSQL."""

import asyncio
from dataclasses import astuple, replace
from datetime import UTC, datetime, timedelta
from importlib.resources import files

import pytest
from test_ai_gateway import ALICE, identity
from test_ai_ledger import migrate, reserve, rows
from vector2.ai.gateway import AI, Llm, Message, Reply
from vector2.ai.ledger import (
    Alert,
    AlertPolicy,
    Ledger,
    Quota,
    QuotaExceeded,
    Usage,
    schema_sql,
)
from vector2.ai.usage import usage_report
from vector2.config.settings import Config
from vector2.core.errors import Invalid
from vector2.data.db import open_db


async def apply(db, sql: str) -> None:
    """Run a migration the way the reviewed files are written: statements end at a semicolon outside $$."""
    statement, in_function = [], False
    async with db.transaction():
        for line in sql.splitlines():
            if line.startswith("--") or line in ("BEGIN;", "COMMIT;"):
                continue
            statement.append(line)
            if line.count("$$") % 2:
                in_function = not in_function
            if line.endswith(";") and not in_function:
                await db._run("\n".join(statement), [])
                statement.clear()
    assert not any(line.strip() for line in statement)


async def settle(ledger, reservation, usage=None, status="succeeded"):
    await ledger.settle(reservation, usage, status=status)


def window(days=3):
    today = datetime.now(UTC).date()
    return today - timedelta(days=days), today


async def test_fresh_install_reports_features_refusals_failures_and_tokens(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        first = await ledger.reserve("blue", "ann", "k1", "fake", "m", Usage(input=5, output=5, cost=5),
                                     tenant_quota=Quota(), user_quota=Quota(), feature="support.reply")
        await settle(ledger, first, Usage(input=7, output=3, cached=2, written=4, cost=10))
        failed = await ledger.reserve("blue", "ann", "k2", "fake", "m", Usage(input=1, output=1),
                                      tenant_quota=Quota(), user_quota=Quota(), feature="support.reply")
        await settle(ledger, failed, status="failed")
        with pytest.raises(QuotaExceeded):
            await ledger.reserve("blue", "ann", "k3", "fake", "m", Usage(input=1, output=1), tenant_quota=Quota(),
                                 user_quota=replace(Quota(), tokens=11), feature="support.reply")
        start, end = window(0)
        report = await usage_report(db, tenant="blue", start=start, end=end)
    row = next(r for r in report.rows if r.feature == "support.reply")
    assert (row.tenant, row.user, row.provider, row.model) == ("blue", "ann", "fake", "m")
    assert (row.calls, row.failures, row.refused) == (2, 1, 1)
    assert (row.input, row.output, row.cached, row.written, row.cost) == (7, 3, 2, 4, 10)
    assert row.average is not None and row.p95 is not None and row.average >= 0
    assert report.estimated and not report.truncated


async def test_upgrade_from_the_0_2_0_schema_keeps_old_rows_and_adds_new_ones(database):
    old_schema = files("vector2.ai").joinpath("ledger_schema.sql").read_text(encoding="utf-8")
    async with open_db(Config({"database": database}).database) as db:
        await apply(db, old_schema)
        async with db.transaction():
            await db._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            await db._run(
                "INSERT INTO vector2_ai.calls (tenant, subject, digest, fence, request_id, provider, model, "
                "admitted_at, lease_until, accounted_at, status, input_tokens, output_tokens, cached_tokens, "
                "reasoning_tokens, cost) VALUES ('blue', 'ann', 'old-1', 'f', 'r', 'fake', 'old-model', "
                "now() - interval '2 days', now() - interval '2 days' + interval '5 seconds', "
                "now() - interval '2 days' + interval '2 seconds', 'succeeded', 10, 5, 1, 0, 40)", [])
        await apply(db, schema_sql(upgrade=True))
        start, end = window(5)
        before = await usage_report(db, tenant="blue", start=start, end=end)
        assert [(r.feature, r.written, r.cost, r.calls) for r in before.rows] == [("", 0, 40, 1)]
        ledger = Ledger(db)
        held = await reserve(ledger, "new", tenant="blue", user="ann", cost=6)
        await settle(ledger, held, Usage(input=2, output=1, written=9, cost=6))
        after = await usage_report(db, tenant="blue", start=start, end=end)
        feature = [r for r in after.rows if r.feature == "" and r.model == "test-model"]
        assert len(after.rows) == 2 and feature and feature[0].written == 9
        # The old rows are untouched.
        assert await rows(db, "SELECT count(*) AS n FROM vector2_ai.calls WHERE digest = 'old-1' AND written_tokens = 0") \
            == [{"n": 1}]


async def test_tenants_see_only_their_own_rows_and_the_unit_uses_the_caller(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        await settle(ledger, await reserve(ledger, "one", tenant="blue", cost=3), Usage(cost=3))
        await settle(ledger, await reserve(ledger, "two", tenant="green", cost=4), Usage(cost=4))
        start, end = window(0)
        blue = await usage_report(db, tenant="blue", start=start, end=end)
        green = await usage_report(db, tenant="green", start=start, end=end)
        assert [r.cost for r in blue.rows] == [3] and [r.cost for r in green.rows] == [4]
        assert all(r.tenant == "blue" for r in blue.rows)
        with pytest.raises(Invalid):
            await usage_report(db, tenant="blue", start=end + timedelta(days=1), end=end)
        with pytest.raises(Invalid):
            await usage_report(db, tenant="blue", start=end - timedelta(days=366), end=end)
        with pytest.raises(Invalid):
            await usage_report(db, tenant="", start=start, end=end)


async def test_report_uses_the_time_index_and_limits_rows(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        for index in range(3):
            held = await reserve(ledger, f"k{index}", tenant="blue", user=f"user{index}", cost=1)
            await settle(ledger, held, Usage(cost=1))
        start, end = window(0)
        report = await usage_report(db, tenant="blue", start=start, end=end, limit=2)
        assert len(report.rows) == 2 and report.truncated
        # The planner needs volume before it prefers the time index over the tenant key.
        async with db.transaction():
            await db._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            await db._run(
                "INSERT INTO vector2_ai.calls (tenant, subject, digest, fence, request_id, provider, model, "
                "admitted_at, lease_until, accounted_at, status, input_tokens, output_tokens, cached_tokens, "
                "reasoning_tokens, cost) SELECT 'blue', 'bulk', 'bulk-' || g, 'f', 'r', 'fake', 'm', "
                "now() - (g % 300) * interval '1 hour', now(), now(), 'succeeded', 0, 0, 0, 0, 1 "
                "FROM generate_series(1, 20000) AS g", [])
        await db._run("ANALYZE vector2_ai.calls", [])
        async with db.transaction():
            await db._run("SET LOCAL enable_seqscan = off", [])
            await db._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            plan, _ = await db._run(
                "EXPLAIN SELECT count(*) FROM vector2_ai.calls WHERE tenant = 'blue' "
                "AND admitted_at >= now() - interval '1 day'", [])
        text = "\n".join(row["QUERY PLAN"] for row in plan)
        assert "calls_rate" in text and "admitted_at" in text, text


async def test_budget_warning_is_given_once_and_only_one_worker_gets_it(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as first, open_db(settings) as second:
        await migrate(first)
        held = await reserve(Ledger(first), "budget", tenant="blue", cost=9)
        await settle(Ledger(first), held, Usage(cost=9))
        policy = AlertPolicy(budget_share=0.8, spike_factor=0)
        ledgers = [Ledger(first), Ledger(second)] * 4
        found = await asyncio.gather(*(
            ledger.warnings("blue", daily_limit=10, monthly_limit=1000, policy=policy) for ledger in ledgers))
        alerts = [alert for group in found for alert in group]
        assert len(alerts) == 1 and alerts[0].kind == "budget_daily"
        assert alerts[0] == Alert("blue", "budget_daily", alerts[0].window, 9, 10)
        assert await Ledger(first).warnings("blue", daily_limit=10, monthly_limit=1000, policy=policy) == []
        other = await Ledger(first).warnings("green", daily_limit=10, monthly_limit=1000, policy=policy)
        assert other == []


async def test_spike_warning_compares_the_last_15_minutes_with_the_day_before(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        async with db.transaction():
            await db._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            await db._run(
                "INSERT INTO vector2_ai.calls (tenant, subject, digest, fence, request_id, provider, model, "
                "admitted_at, lease_until, accounted_at, status, input_tokens, output_tokens, cached_tokens, "
                "reasoning_tokens, cost) "
                "SELECT 'blue', 'ann', 'base-' || g, 'f', 'r', 'fake', 'm', now() - interval '1 hour', "
                "now() - interval '1 hour' + interval '1 second', now() - interval '1 hour', 'succeeded', 0, 0, 0, 0, 10 "
                "FROM generate_series(1, 95) AS g", [])
        ledger = Ledger(db)
        policy = AlertPolicy(budget_share=0, spike_factor=3)
        held = await reserve(ledger, "spike", tenant="blue", cost=100, tenant_quota=Quota(daily_cost=10**9, monthly_cost=10**9))
        await settle(ledger, held, Usage(cost=100))
        first = await ledger.warnings("blue", daily_limit=10**9, monthly_limit=10**9, policy=policy, check_spike=True)
        assert [a.kind for a in first] == ["spike"] and first[0].observed == 100 and first[0].threshold == 30
        assert await ledger.warnings("blue", daily_limit=10**9, monthly_limit=10**9, policy=policy,
                                     check_spike=True) == []


async def test_a_failing_warning_hook_never_breaks_the_call(database):
    class Priced:
        name = "fake"

        async def chat(self, model, messages, limit, key):
            return Reply("answer", Usage(input=10, output=2))

    seen = []

    def broken(alert):
        seen.append(alert)
        raise RuntimeError("the app's alert channel is down")

    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        priced = Llm(Priced(), "priced", max_input=64, max_output=2, input_price=4, output_price=4)
        # The reservation is (64 + 2) * 4 = 264, under the 300 budget. The answer costs 10 * 4 + 2 * 4 = 48,
        # which is past 10 percent of the budget, so the warning fires after the call.
        ai = AI(Ledger(db), tenant=Quota(daily_cost=300), user=Quota(daily_cost=300), on_alert=broken,
                alerts=AlertPolicy(budget_share=0.1, spike_factor=0))
        reply = await identity(ALICE, lambda: ai.complete(priced, (Message("user", "hi"),), key="hook-1"))
    assert reply.value == "answer"
    assert [a.kind for a in seen] == ["budget_daily"]


def test_ai_upgrade_cli_prints_only_the_v2_step(capsys):
    from vector2.cli.main import main

    assert main(["ai", "upgrade"]) == 0
    out = capsys.readouterr().out
    assert out == schema_sql(upgrade=True)
    assert "CREATE TABLE vector2_ai.refusals" in out and "CREATE TABLE vector2_ai.calls" not in out


def test_ai_usage_cli_needs_a_tenant(capsys):
    from vector2.cli.main import main

    assert main(["ai", "usage", "--app", "missing.py"]) != 0
    assert "--tenant" in capsys.readouterr().err


class Priced:
    name = "fake"

    def __init__(self, usage=None):
        self.usage = usage or Usage(input=10, output=2)

    async def chat(self, model, messages, limit, key):
        return Reply("answer", self.usage)


class SpyLedger(Ledger):
    def __init__(self, db):
        super().__init__(db)
        self.checks = []

    async def warnings(self, tenant, **kwargs):
        self.checks.append(kwargs["check_spike"])
        return await super().warnings(tenant, **kwargs)


async def test_a_slow_hook_never_turns_a_settled_answer_into_a_timeout(database):
    import time

    def slow(alert):
        time.sleep(3)

    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        priced = Llm(Priced(), "priced", max_input=64, max_output=2, input_price=4, output_price=4)
        ai = AI(Ledger(db), tenant=Quota(daily_cost=300), user=Quota(daily_cost=300), on_alert=slow,
                alerts=AlertPolicy(budget_share=0.1, spike_factor=0), timeout="1s")
        started = time.monotonic()
        reply = await identity(ALICE, lambda: ai.complete(priced, (Message("user", "hi"),), key="slow-1"))
        elapsed = time.monotonic() - started
    assert reply.value == "answer" and elapsed < 2.5


async def test_warnings_are_skipped_for_a_free_call_and_the_spike_scan_runs_once_a_minute(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        spy = SpyLedger(db)
        free = Llm(Priced(Usage()), "free", max_input=64, max_output=2, input_price=0, output_price=0)
        paid = Llm(Priced(), "paid", max_input=64, max_output=2, input_price=4, output_price=4)
        ai = AI(spy, tenant=Quota(daily_cost=1000), user=Quota(daily_cost=1000),
                alerts=AlertPolicy(budget_share=0.1, spike_factor=3))
        await identity(ALICE, lambda: ai.complete(free, (Message("user", "hi"),), key="free-1"))
        assert spy.checks == []
        await identity(ALICE, lambda: ai.complete(paid, (Message("user", "hi"),), key="paid-1"))
        await identity(ALICE, lambda: ai.complete(paid, (Message("user", "hi"),), key="paid-2"))
        assert spy.checks == [True, False]


async def test_a_v1_worker_and_the_new_code_both_work_after_the_upgrade_with_only_documented_grants(database):
    role = f"ai_worker_{database['name']}"
    settings = Config({"database": database}).database
    async with open_db(settings) as owner:
        await apply(owner, files("vector2.ai").joinpath("ledger_schema.sql").read_text(encoding="utf-8"))
        # The v1 grants, as ledger_schema.sql describes them, for the application role.
        await owner._run(f"CREATE ROLE {role}", [])
        await owner._run(f"GRANT USAGE ON SCHEMA vector2_ai TO {role}", [])
        await owner._run(f"GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA vector2_ai TO {role}", [])
        await owner._run(f"GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA vector2_ai TO {role}", [])
        await apply(owner, schema_sql(upgrade=True))
        # A v1 worker, before the new grants: eleven reserve arguments and five settle entries.
        async with owner.transaction():
            await owner._run(f"SET LOCAL ROLE {role}", [])
            decision, _ = await owner._run(
                "SELECT vector2_ai.reserve($1, $2, $3, $4, $5, $6, $7, $8::bigint[], $9::bigint[], $10::bigint[], "
                "$11::bigint) AS decision",
                ["blue", "ann", "v1-digest", "v1-fence", "fake", "m", "req",
                 [5, 5, 0, 0, 5], list(astuple(Quota())), list(astuple(Quota())), 300],
            )
        assert decision[0]["decision"] == "admitted"
        async with owner.transaction():
            await owner._run(f"SET LOCAL ROLE {role}", [])
            await owner._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            await owner._run("SELECT vector2_ai.settle('blue', 'ann', 'v1-digest', 'v1-fence', 'succeeded', "
                              "ARRAY[7, 3, 0, 0, 4]::bigint[])", [])
        # The header of the upgrade lists the grants; the test runs exactly those lines.
        grants = [line[3:].replace("<app role>", role)
                  for line in schema_sql(upgrade=True).splitlines() if line.startswith("-- GRANT ")]
        assert len(grants) == 4
        for grant in grants:
            await owner._run(grant, [])
        await owner._run(f"ALTER DATABASE {database['name']} SET role TO {role}", [])
    async with open_db(settings) as worker:
        # The new code: feature names, warnings, and a refusal.
        ledger = Ledger(worker)
        held = await ledger.reserve("blue", "ann", "v2-digest", "fake", "m", Usage(input=1, output=1, cost=1),
                                    tenant_quota=Quota(), user_quota=Quota(), feature="orders.ask")
        await ledger.settle(held, Usage(input=2, output=2, written=3, cost=2))
        await ledger.warnings("blue", daily_limit=10, monthly_limit=100, policy=AlertPolicy(), check_spike=True)
        with pytest.raises(QuotaExceeded):
            await ledger.reserve("blue", "ann", "v2-over", "fake", "m", Usage(input=1, output=1),
                                 tenant_quota=Quota(), user_quota=replace(Quota(), tokens=1), feature="orders.ask")
        async with worker.transaction():
            await worker._run("SELECT set_config('vector2_ai.tenant', 'blue', true)", [])
            worker_rows = await worker._run(
                "SELECT feature, status FROM vector2_ai.calls ORDER BY admitted_at", [])
    assert [(r["feature"], r["status"]) for r in worker_rows[0]] == [("", "succeeded"), ("orders.ask", "succeeded")]


async def _seed_usage(database, tenant="blue", feature="orders.ask"):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        held = await ledger.reserve(tenant, "ann", "seed-1", "fake", "m", Usage(input=2, output=1, cost=3),
                                    tenant_quota=Quota(), user_quota=Quota(), feature=feature)
        await ledger.settle(held, Usage(input=2, output=1, cost=3))


async def test_the_usage_route_needs_the_permission_and_shows_only_the_callers_tenant(database, tls):
    from vector2 import App, Caller
    from vector2.ai.usage import AiUsage

    await _seed_usage(database)
    today = datetime.now(UTC).date().isoformat()
    app = App(AiUsage, config={"database": database}, tokens={
        "reader": Caller("blue", "ann", ("ai-usage:read",)),
        "plain": Caller("blue", "ann", ()),
        "other": Caller("green", "carol", ("ai-usage:read",)),
    })
    path = f"/ai-usage/report?start={today}&end={today}"
    async with app.serve(**tls.files) as server:
        allowed = await tls.get(server.port, path, token="reader")
        denied = await tls.get(server.port, path, token="plain")
        second = await tls.get(server.port, path, token="other")
    assert allowed.status == 200
    assert [row["feature"] for row in allowed.json["rows"]] == ["orders.ask"]
    assert denied.status in (401, 403)
    assert second.status == 200 and second.json["rows"] == []


def test_the_cli_reports_one_tenant_end_to_end_and_refuses_bad_dates(database, tmp_path, capsys):
    import asyncio

    from vector2.cli.main import main
    from vector2.core.osfs import selector_loop_factory

    asyncio.run(_seed_usage(database), loop_factory=selector_loop_factory())
    app_file = tmp_path / "usage_app.py"
    app_file.write_text(
        "from vector2 import App, Caller\n"
        "from vector2.ai.usage import AiUsage\n"
        f"app = App(AiUsage, config={{'database': {database!r}}}, "
        "tokens={'reader': Caller('blue', 'ann', ('ai-usage:read',))})\n",
        encoding="utf-8",
    )
    today = datetime.now(UTC).date().isoformat()
    assert main(["ai", "usage", "--app", str(app_file), "--tenant", "blue", "--start", today, "--end", today]) == 0
    out = capsys.readouterr().out
    assert "Usage for tenant blue" in out and "orders.ask" in out
    assert main(["ai", "usage", "--app", str(app_file), "--tenant", "blue", "--start", "2026-13-40"]) != 0
    assert "YYYY-MM-DD" in capsys.readouterr().err


async def test_an_empty_feature_takes_the_running_operation_name(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(daily_cost=300), user=Quota(daily_cost=300))
        priced = Llm(Priced(), "priced", max_input=64, max_output=2, input_price=4, output_price=4)
        await identity(ALICE, lambda: ai.complete(priced, (Message("user", "hi"),), key="op-1"))
        features = await rows(db, "SELECT feature FROM vector2_ai.calls")
    assert [row["feature"] for row in features] == ["test.operation"]
