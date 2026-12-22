"""Exercise durable AI admission and accounting with local PostgreSQL."""

import asyncio
from dataclasses import replace

import pytest

from vector2.ai.ledger import DuplicateRequest, Ledger, Quota, QuotaExceeded, SpendLimit, Usage, schema_sql
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError, Invalid
from vector2.data.db import open_db


async def migrate(db):
    # Statements end at a semicolon outside a dollar-quoted function body.
    statement = []
    in_function = False
    async with db.transaction():
        for line in schema_sql().splitlines():
            if line.startswith("--") or line in ("BEGIN;", "COMMIT;"):
                continue
            statement.append(line)
            if line.count("$$") % 2:
                in_function = not in_function
            if line.endswith(";") and not in_function:
                await db._run("\n".join(statement), [])
                statement.clear()
    assert not any(line.strip() for line in statement)


async def reserve(
    ledger, key, *, tenant="tenant", user="user", tenant_quota=Quota(),
    user_quota=Quota(), cost=10, lease=300, input=5, output=10,
):
    return await ledger.reserve(
        tenant, user, key, "fake", "test-model", Usage(input=input, output=output, cost=cost),
        tenant_quota=tenant_quota, user_quota=user_quota, lease=lease, request_id="server-request",
    )


async def rows(db, sql):
    return (await db._run(sql, []))[0]


async def test_workers_share_tenant_budget_and_isolate_other_tenants(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as first, open_db(settings) as second:
        await migrate(first)
        one, two = Ledger(first), Ledger(second)
        limit = replace(Quota(), daily_cost=10, monthly_cost=10)
        admitted = await asyncio.gather(
            reserve(one, "same", tenant_quota=limit),
            reserve(two, "same", user="other", tenant_quota=limit),
            return_exceptions=True,
        )
        held = [item for item in admitted if not isinstance(item, BaseException)]
        assert len(held) == 1
        assert sum(isinstance(item, SpendLimit) for item in admitted) == 1
        await reserve(two, "same", tenant="second", tenant_quota=limit)
        successful = Usage(input=3, output=2, cached=1, reasoning=1, cost=4)
        await two.settle(held[0], successful)
        await one.settle(held[0], Usage(cost=8))
        assert await rows(first, "SELECT provider, model, request_id, status, input_tokens, output_tokens, "
                                  "cached_tokens, reasoning_tokens, cost FROM vector2_ai.calls "
                                  "WHERE tenant = 'tenant'") == [
            dict(provider="fake", model="test-model", request_id="server-request", status="succeeded",
                 input_tokens=3, output_tokens=2, cached_tokens=1, reasoning_tokens=1, cost=4)
        ]
        with pytest.raises(DuplicateRequest):
            await reserve(two, "same", user=held[0].user)
        await reserve(one, "next", tenant_quota=limit, cost=6)


@pytest.mark.parametrize("quota", [
    replace(Quota(), requests_per_minute=1),
    replace(Quota(), parallel=1),
    replace(Quota(), tokens=15),
])
async def test_user_limits_do_not_block_other_users(database, quota):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        await reserve(ledger, "first", user_quota=quota)
        with pytest.raises(QuotaExceeded):
            await reserve(ledger, "next", user_quota=quota, output=11)
        await reserve(ledger, "first", user="other", user_quota=quota)


async def test_rolling_token_budget_includes_recent_and_active_reservations(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        limit = replace(Quota(), tokens=22)
        first = await reserve(ledger, "initial", tenant_quota=limit)
        with pytest.raises(QuotaExceeded):
            await reserve(ledger, "next", user="second", tenant_quota=limit)
        await db._run("UPDATE vector2_ai.calls SET admitted_at = now() - interval '61 seconds'", [])
        with pytest.raises(QuotaExceeded):
            await reserve(ledger, "next", user="second", tenant_quota=limit)
        await ledger.settle(first, Usage(input=2, output=1))
        await reserve(ledger, "next", user="second", tenant_quota=limit)


async def test_concurrent_idempotency_and_definitive_rejection(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as first, open_db(settings) as second:
        await migrate(first)
        admitted = await asyncio.gather(
            reserve(Ledger(first), "repeat"), reserve(Ledger(second), "repeat"), return_exceptions=True,
        )
        assert sum(isinstance(item, DuplicateRequest) for item in admitted) == 1
        for call in admitted:
            if not isinstance(call, BaseException):
                await Ledger(second).settle(call, status="failed")
        assert await rows(first, "SELECT status, cost FROM vector2_ai.calls") == [dict(status="failed", cost=0)]
        assert await rows(second, "SELECT cost FROM vector2_ai.spend") == []


async def test_unknown_charges_once_and_breaker_blocks_free_calls(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        for status in ("cancelled", "uncertain"):
            held = await reserve(ledger, status)
            await ledger.settle(held, status=status)
            await ledger.settle(held, status=status)
        held = await reserve(ledger, "underestimated")
        await ledger.settle(held, Usage(cost=15))
        assert await rows(db, "SELECT sum(cost)::bigint AS total FROM vector2_ai.calls") == [{"total": 35}]
        assert await rows(db, "SELECT cost::bigint AS total FROM vector2_ai.spend WHERE subject = ''") == [{"total": 35}]
        with pytest.raises(SpendLimit):
            await reserve(ledger, "free", cost=0, tenant_quota=replace(Quota(), breaker_cost=35))
        with pytest.raises(SpendLimit):
            await reserve(ledger, "monthly", cost=1, user_quota=replace(Quota(), monthly_cost=35))


async def test_active_hold_crosses_utc_periods_and_expiry_is_accounted_once(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ledger = Ledger(db)
        held = await reserve(ledger, "older")
        prior_month = "date_trunc('month', clock_timestamp(), 'UTC') - interval '1 second'"
        await db._run(f"UPDATE vector2_ai.calls SET admitted_at = {prior_month}", [])
        limit = replace(Quota(), daily_cost=10, monthly_cost=10)
        with pytest.raises(SpendLimit):
            await reserve(ledger, "next", tenant_quota=limit, cost=1)
        await db._run(f"UPDATE vector2_ai.calls SET lease_until = {prior_month}", [])
        await reserve(ledger, "next", tenant_quota=limit)
        await ledger.settle(held, Usage(cost=2))
        assert await rows(db, "SELECT status, cost FROM vector2_ai.calls ORDER BY admitted_at") == [
            dict(status="uncertain", cost=10), dict(status="active", cost=10)
        ]
        assert await rows(db, "SELECT cost::bigint AS total FROM vector2_ai.spend WHERE subject = ''") == [{"total": 10}]


async def test_independent_commit_and_failed_settlement_rollback(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as first, open_db(settings) as second:
        await migrate(first)
        ledger = Ledger(first)
        with pytest.raises(RuntimeError, match="abort the application command"):
            async with first.transaction():
                await first._run("CREATE TABLE should_rollback (value int)", [])
                held = await reserve(ledger, "retained")
                raise RuntimeError("abort the application command")
        assert await rows(second, "SELECT to_regclass('should_rollback') IS NULL AS rolled_back") == [{"rolled_back": True}]
        with pytest.raises(DuplicateRequest):
            await reserve(Ledger(second), "retained")
        await second._run("ALTER TABLE vector2_ai.spend ADD CHECK (cost < 10)", [])
        with pytest.raises(DatabaseError):
            await ledger.settle(held, status="uncertain")
        assert await rows(second, "SELECT status FROM vector2_ai.calls") == [{"status": "active"}]
        assert await rows(second, "SELECT cost FROM vector2_ai.spend") == []
        with pytest.raises(RuntimeError, match="abort settlement caller"):
            async with first.transaction():
                await first._run("SELECT true", [])
                await ledger.settle(held, Usage(cost=5))
                raise RuntimeError("abort settlement caller")
        assert await rows(second, "SELECT status, cost FROM vector2_ai.calls") == [{"status": "succeeded", "cost": 5}]


async def test_application_role_scopes_database_rows_and_restores_session(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as owner:
        await migrate(owner)
        await owner._run("CREATE ROLE ai_runtime", [])
        await owner._run("GRANT USAGE ON SCHEMA vector2_ai TO ai_runtime", [])
        await owner._run("GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA vector2_ai TO ai_runtime", [])
        await owner._run("GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA vector2_ai TO ai_runtime", [])
        await owner._run(f"ALTER DATABASE {database['name']} SET role TO ai_runtime", [])
        async with open_db(settings) as app:
            ledger = Ledger(app)
            limits = replace(Quota(), monthly_cost=10)
            first = await reserve(ledger, "same", tenant_quota=limits)
            second = await reserve(ledger, "same", tenant="second", tenant_quota=limits)
            await ledger.settle(first, Usage(cost=9))
            await ledger.settle(second, Usage(cost=1))
            assert await rows(app, "SELECT current_user AS role") == [{"role": "ai_runtime"}]
            assert await rows(app, "SELECT tenant FROM vector2_ai.calls") == []
            assert await rows(app, "SELECT tenant FROM vector2_ai.spend") == []
            with pytest.raises(SpendLimit):
                await reserve(ledger, "next", tenant_quota=limits, cost=2)
            await reserve(ledger, "next", tenant="second", tenant_quota=limits, cost=2)
        assert await rows(owner, "SELECT digest = 'same' AS plain_key FROM vector2_ai.calls LIMIT 1") == [
            {"plain_key": False}
        ]


async def test_accounting_values_fail_before_sql():
    ledger = Ledger(None)
    for invalid in (dict(lease=0), dict(lease=301), dict(user=""), dict(tenant="a" * 257)):
        with pytest.raises(Invalid):
            await reserve(ledger, "key", **invalid)
    with pytest.raises(Invalid):
        Usage(output=True)
    with pytest.raises(Invalid):
        Quota(parallel=1025)
