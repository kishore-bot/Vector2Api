"""Worker-local method caching on real PostgreSQL."""

import asyncio
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Db, Secret, cached, command, invalidate, query, unit
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.data.batch import handler
from vector2.data.db import open_db
from vector2.testing import TestApp


@dataclass
class Price:
    number: int
    remarks: list[str]


async def seed(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        await db._run("CREATE TABLE method_prices (id bigint PRIMARY KEY, amount bigint NOT NULL)", [])
        await db._run("INSERT INTO method_prices VALUES (1, 10)", [])
    return settings


async def test_uncached_routes_never_enter_the_cache(database, tls, monkeypatch):
    from vector2.core import caching
    from vector2.data.cache import QueryCache

    await seed(database)

    def unexpected(*args, **kwargs):
        pytest.fail("An uncached operation entered cache code.")

    monkeypatch.setattr(caching, "cache_context", unexpected)
    monkeypatch.setattr(QueryCache, "load", unexpected)
    monkeypatch.setattr(QueryCache, "_start", unexpected)

    @unit(path="/")
    class Prices:
        db: Db

        @query(public=True)
        async def price(self) -> int:
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = 1", [])
            return rows[0]["amount"]

    app = App(Prices, config={"database": database})
    async with app.serve(**tls.files) as server:
        assert app._graph.cache is None
        for _ in range(3):
            reply = await tls.get(server.port, "/price")
            assert reply.status == 200 and reply.json == 10


@pytest.mark.parametrize("mode", ["ok", "cancel", "failure"])
async def test_thousand_callers_share_a_postgres_load(database, mode):
    from vector2.core.caching import cache_context

    await seed(database)
    entered, resume = asyncio.Event(), asyncio.Event()
    calls = 0

    @unit
    class Products:
        db: Db

        @cached(ttl="30s", tags=("products",))
        async def price(self, identifier: int) -> Price:
            nonlocal calls
            calls += 1
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = $1", [identifier])
            entered.set()
            await resume.wait()
            if mode == "failure" and calls == 1:
                raise ValueError("fixture load failed")
            return Price(rows[0]["amount"], [])

    app = App(Products, config={"database": database})
    async with app._graph.running():
        products = app._graph.values[app._graph.units[Products]]

        async def request(caller):
            return await products.price(1)

        invoke = cache_context(handler(request, "Products.read", 0, False, False), lambda: app._graph.cache)
        caller = Caller("blue", "one")
        first = asyncio.create_task(invoke(caller))
        tasks = [first]
        try:
            async with asyncio.timeout(10):
                await entered.wait()
                tasks.extend(asyncio.create_task(invoke(caller)) for _ in range(999))
                await asyncio.sleep(0)
                if mode == "cancel":
                    first.cancel()
                    with pytest.raises(asyncio.CancelledError):
                        await first
                resume.set()
                results = await asyncio.gather(*tasks, return_exceptions=True)
            assert calls == 1
            if mode == "failure":
                assert all(isinstance(result, ValueError) for result in results)
                assert (await invoke(caller)).number == 10
                assert calls == 2
            else:
                prices = results[1:] if mode == "cancel" else results
                assert all(result == Price(10, []) for result in prices)
                prices[0].remarks.append("local change")
                assert prices[1].remarks == []
                assert (await invoke(caller)).remarks == []
                assert calls == 1
        finally:
            resume.set()
            for task in tasks:
                if not task.done():
                    task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)


async def test_identity_and_permissions_checked_before_hits(database):
    from vector2.data.batch import request

    await seed(database)
    calls = 0

    @unit
    class Prices:
        db: Db

        @cached(ttl="30s", tags=("products",), allow="price:read")
        async def price(self, identifier: int) -> str:
            nonlocal calls
            calls += 1
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = $1", [identifier])
            caller = request().caller
            return f"{caller.tenant}:{caller.user_id}:{rows[0]['amount']}"

        @query
        async def read(self, identifier: int) -> str:
            return await self.price(identifier)

    tokens = {
        f"{tenant}-{user}": Caller(tenant, user, ("price:read",))
        for tenant in ("blue", "green") for user in ("one", "two")
    } | {"revoked": Caller("blue", "one")}
    async with TestApp(App(Prices, tokens=tokens, config={"database": database})) as test:
        requests = [(f"{tenant}-{user}", f"{tenant}:{user}:10")
                    for tenant in ("blue", "green") for user in ("one", "two")] * 4
        results = await asyncio.gather(*(
            test.call("Prices.read", {"identifier": 1}, token=token) for token, _ in requests
        ))
        assert [reply.json for reply in results] == [expected for _, expected in requests]
        assert calls == 4
        assert (await test.call("Prices.read", {"identifier": 1}, token="revoked")).status == 403
        assert calls == 4


def test_cached_types_refuse_secrets_at_startup():
    @unit
    class Vault:
        @cached(ttl="1m")
        async def data(self) -> list[Secret]:
            return []

    with pytest.raises(StartupError, match="Secret"):
        App(Vault, config={})


async def test_commit_voids_active_load_and_rollback_preserves_entry(database):
    await seed(database)
    read_old, allow_old = asyncio.Event(), asyncio.Event()
    calls = 0

    @unit
    class Products:
        db: Db

        @cached(ttl="30s", tags=("products",), share="public")
        async def price(self) -> int:
            nonlocal calls
            calls += 1
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = 1", [])
            if calls == 1:
                read_old.set()
                await allow_old.wait()
            return rows[0]["amount"]

        @query(public=True)
        async def read(self) -> int:
            return await self.price()

        @command(public=True)
        async def write(self, amount: int, rollback: bool) -> int:
            await self.db._run("UPDATE method_prices SET amount = $1 WHERE id = 1", [amount])
            await invalidate("products")
            assert await self.price() == amount
            if rollback:
                raise RuntimeError("rollback fixture")
            return amount

    async with TestApp(App(Products, config={"database": database})) as test:
        task = asyncio.create_task(test.call("Products.read"))
        try:
            async with asyncio.timeout(10):
                await read_old.wait()
                assert (await test.call("Products.write", {"amount": 20, "rollback": False})).status == 200
                allow_old.set()
                assert (await task).json == 20
                assert (await test.call("Products.read")).json == 20
                assert calls == 3
                assert (await test.call("Products.write", {"amount": 30, "rollback": True})).status == 500
                assert (await test.call("Products.read")).json == 20
                assert calls == 4
        finally:
            allow_old.set()
            await asyncio.gather(task, return_exceptions=True)


async def test_more_than_1024_invalidations_are_not_lost(database):
    await seed(database)

    @unit
    class Products:
        db: Db

        @cached(ttl="30s", tags=("last",), share="public")
        async def price(self) -> int:
            rows, _ = await self.db._run("SELECT amount FROM method_prices WHERE id = 1", [])
            return rows[0]["amount"]

        @query(public=True)
        async def read(self) -> int:
            return await self.price()

        @command(public=True)
        async def write(self) -> None:
            await self.db._run("UPDATE method_prices SET amount = 20 WHERE id = 1", [])
            async with self.db.transaction():
                for i in range(1100):
                    await invalidate(f"tag-{i}")
                await invalidate("last")

    async with TestApp(App(Products, config={"database": database})) as test:
        assert (await test.call("Products.read")).json == 10
        assert (await test.call("Products.write")).status == 200
        assert (await test.call("Products.read")).json == 20


async def test_testapp_can_clear_and_advance_cache(database):
    await seed(database)
    calls = 0

    @unit
    class Products:
        db: Db

        @cached(ttl="5s", share="public")
        async def optional(self) -> int | None:
            nonlocal calls
            calls += 1
            await self.db._run("SELECT 1", [])
            return None

        @query(public=True)
        async def read(self) -> int | None:
            return await self.optional()

    async with TestApp(App(Products, config={"database": database})) as test:
        for _ in range(2):
            assert (await test.call("Products.read")).json is None
        assert calls == 1
        test.advance_cache("5s")
        assert (await test.call("Products.read")).json is None
        assert calls == 2
        test.clear_cache()
        assert (await test.call("Products.read")).json is None
        assert calls == 3


async def test_a_tenant_cannot_evict_its_neighbors():
    from types import SimpleNamespace
    from vector2.data.cache import QueryCache

    cache = QueryCache(SimpleNamespace(cache_entries=8, cache_bytes=16384, cache_max_ttl=30))
    loads = 0

    async def fill():
        nonlocal loads
        loads += 1
        return ["x" * 100]

    async def load(tenant, number):
        return await cache.load((("tenant", tenant, "user"), "method", "Products.price", number),
                                {("tag", "prices")}, 30, fill, label="Products.price")

    try:
        for number in range(8):
            await load("blue", number)
        await load("green", 0)
        for number in range(8, 80):
            await load("blue", number)
        before = loads
        await load("green", 0)
        assert loads == before
        assert 0 < cache.stats()["bytes"] <= 16384
        assert len(cache.entries) <= 8
    finally:
        await cache.aclose()


async def test_load_recursion_and_waiter_deadline_are_independent(monkeypatch):
    from vector2.core.errors import Invalid, Overloaded
    from vector2.data.cache import QueryCache

    cache = QueryCache()
    label = "Products.price"
    key = (("public",), label)

    async def loop():
        return await cache.load(key, (), 5, loop, label=label)

    with pytest.raises(Invalid, match="called itself"):
        await cache.load(key, (), 5, loop, label=label)

    monkeypatch.setattr("vector2.data.cache._MAX_KEY_WAITERS", 2)
    entered, resume = asyncio.Event(), asyncio.Event()

    async def slow():
        entered.set()
        await resume.wait()
        return None

    async def wait():
        return await cache.load(key, (), 5, slow, label=label)

    first = asyncio.create_task(wait())
    try:
        async with asyncio.timeout(2):
            await entered.wait()
            second = asyncio.create_task(wait())
            await asyncio.sleep(0)
            with pytest.raises(Overloaded):
                await wait()
            second.cancel()
            with pytest.raises(asyncio.CancelledError):
                await second
            with pytest.raises(TimeoutError):
                async with asyncio.timeout(0.01):
                    await wait()
            resume.set()
            assert await first is None
    finally:
        resume.set()
        await cache.aclose()
        await asyncio.gather(first, return_exceptions=True)
