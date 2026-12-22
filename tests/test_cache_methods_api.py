"""Cache declarations and the completion boundary for PostgreSQL commits."""

import asyncio
from types import SimpleNamespace

import pytest

from vector2 import App, Caller, cached, command, invalidate, query, unit
from vector2.core.errors import DatabaseError
from vector2.data.batch import request
from vector2.data.tx import Transaction
from vector2.testing import TestApp


async def test_inherited_query_shares_without_database_and_resets_at_restart():
    calls = 0

    class Base:
        @cached(ttl="1m", tags=("data",), share="public")
        @query(public=True)
        async def result(self) -> int:
            nonlocal calls
            calls += 1
            return calls

    @unit
    class Service(Base):
        @command(public=True)
        async def refresh(self) -> None:
            await invalidate("data")

    app = App(Service, config={})
    async with TestApp(app) as test:
        assert (await test.call("Service.result")).json == 1
        assert (await test.call("Service.result")).json == 1
        assert (await test.call("Service.refresh")).status == 200
        assert (await test.call("Service.result")).json == 2
    async with TestApp(app) as test:
        assert (await test.call("Service.result")).json == 3


async def test_tenant_sharing_keeps_permissions_and_tenants_separate():
    calls = 0

    @unit
    class Service:
        @query(allow="read")
        @cached(ttl="1m", share="tenant")
        async def result(self) -> str:
            nonlocal calls
            calls += 1
            caller = request().caller
            assert not caller.user_id
            return f"{caller.tenant}:{calls}"

    app = App(Service, config={}, tokens={
        "one": Caller("green", "one", ("read",)),
        "two": Caller("green", "two", ("read",)),
        "extra": Caller("green", "two", ("read", "extra")),
        "blue": Caller("blue", "one", ("read",)),
        "denied": Caller("green", "one"),
    })
    async with TestApp(app) as test:
        assert (await test.call("Service.result", token="one")).json == "green:1"
        assert (await test.call("Service.result", token="two")).json == "green:1"
        assert (await test.call("Service.result", token="extra")).json == "green:2"
        assert (await test.call("Service.result", token="blue")).json == "blue:3"
        assert (await test.call("Service.result", token="denied")).status == 403


@pytest.mark.parametrize("outcome", ["cancelled", "unknown", "rolled_back"])
async def test_cache_invalidation_follows_commit_outcome(outcome):
    submitted, invalidated_again = asyncio.Event(), asyncio.Event()
    invalidations = []
    commit = None

    def finish(_id, committing, future):
        nonlocal commit
        assert committing
        commit = future
        submitted.set()

    def invalidate_cache(tags):
        invalidations.append(tags)
        if len(invalidations) == 2:
            invalidated_again.set()

    class Cache:
        invalidate = staticmethod(invalidate_cache)

    cache = Cache()
    tx = Transaction("fixture")
    tx.db = SimpleNamespace(_native=SimpleNamespace(finish=finish), _cache=cache, long_transaction=float("inf"))
    tx.id = 1
    tx._begun = asyncio.get_running_loop().create_future()
    tx._begun.set_result(None)
    tx.changes.add("products")

    async with asyncio.timeout(2):
        task = asyncio.create_task(tx.commit())
        await submitted.wait()
        if outcome == "cancelled":
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
            assert invalidations == [{"products"}]
            commit.set_result(None)
            await invalidated_again.wait()
            assert invalidations == [{"products"}, {"products"}]
        else:
            code = "08007" if outcome == "unknown" else "23505"
            commit.set_exception(DatabaseError("fixture COMMIT failure", code))
            with pytest.raises(DatabaseError):
                await task
            assert invalidations == ([{"products"}] if outcome == "unknown" else [])
