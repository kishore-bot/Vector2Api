"""Opt-in ORM caching, with real HTTP/3 requests and PostgreSQL statements."""

import asyncio
from typing import Annotated

import pytest

from vector2 import App, Caller, DatabaseError, Db, Model, Ref, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db


class Product(Model):
    id: int = key()
    tags: list[str]


class Line(Model):
    id: int = key()
    product: Annotated[int, Ref(Product, on_delete="cascade")]


class Bookmark(Model):
    id: int = key()
    product: Annotated[int | None, Ref(Product, on_delete="set_null")]


def by_id(n):
    return query(Product).where(Product.id == n)


@unit(path="/")
class Catalog:
    db: Db

    @query
    async def product(self, n: int) -> str:
        # No Caller argument. Authenticated requests still need distinct cache keys.
        row, = await self.db.all(by_id(n), cache="30s")
        original = ",".join(row.tags) if n != 4 else str(len(row.tags))
        row.tags.append("changed")
        return original

    @query(public=True)
    async def shared(self) -> str:
        row, = await self.db.all(by_id(1), cache="30s")
        return row.tags[0]

    @query
    async def plain(self) -> str:
        row, = await self.db.all(by_id(1))
        return row.tags[0]

    @query
    async def short(self) -> str:
        row, = await self.db.all(by_id(1), cache="10ms")
        return row.tags[0]

    @query
    async def related(self) -> list[int]:
        lines = await self.db.all(Line, cache="30s")
        bookmarks = await self.db.all(Bookmark, cache="30s")
        return [len(lines), bookmarks[0].product or 0]

    @query
    async def write(self, mode: str) -> str:
        try:
            async with self.db.transaction():
                row = await self.db.get(Product, 1)
                if mode == "delete":
                    await self.db.delete(row)
                elif mode == "raw":
                    await self.db.sql(t"UPDATE products SET tags='[]' WHERE id=2")
                else:
                    await self.db.update(row, tags=["saved"])
                    # Neither a locked nor an ordinary read may use a cached row here.
                    for select in (by_id(1), by_id(1).lock()):
                        changed, = await self.db.all(select, cache="30s")
                        assert changed.tags == ["saved"]
                    if mode == "rollback":
                        raise ValueError("undo")
        except ValueError as error:
            assert str(error) == "undo"
        return mode


@pytest.fixture
def reads(monkeypatch):
    calls = []
    original = Db._run

    async def count(db, sql, *args, **kwargs):
        if sql.startswith("SELECT") and ' FROM "' in sql:
            calls.append(sql)
        return await original(db, sql, *args, **kwargs)

    monkeypatch.setattr(Db, "_run", count)
    return calls


async def prepare(database, **limits):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Product, Line, Bookmark)
        for tag in ("one", "two", "three"):
            await db.add(Product(tags=[tag]))
        await db.add(Product(tags=["x" * 1000] * 32))
        await db.add(Line(product=1))
        await db.add(Bookmark(product=1))
    return App(Catalog, tokens={"a": Caller("first"), "b": Caller("second")},
               config={"database": database | limits})


async def read(tls, server, path="/product?n=1", token="a"):
    reply = await tls.get(server.port, path, token=token)
    assert reply.status == 200, reply.body
    return reply.json


async def test_cache_spaces_values_mutability_and_expiry(database, tls, reads):
    app = await prepare(database)
    async with app.serve(**tls.files) as server:
        reads.clear()
        for token in ("a", "a", "a", "b", "b"):
            assert await read(tls, server, token=token) == "one"
        assert len(reads) == 2
        for _ in range(2):
            assert await read(tls, server, "/shared", None) == "one"
        assert len(reads) == 3
        assert await read(tls, server, "/product?n=2") == "two"
        assert len(reads) == 4
        for _ in range(2):
            assert await read(tls, server, "/plain") == "one"
        assert len(reads) == 6
    async with app.serve(**tls.files) as server:
        reads.clear()
        assert await read(tls, server, "/short") == "one"
        await asyncio.sleep(0.08)
        assert await read(tls, server, "/short") == "one"
        assert len(reads) == 2
    async with open_db(Config({"database": database}).database) as db:
        reads.clear()
        for _ in range(2):
            await db.all(Product, cache="30s")
        assert len(reads) == 2


async def test_cache_lru_and_bytes(database, tls, reads):
    app = await prepare(database, cache_entries=2, cache_bytes=16384)
    async with app.serve(**tls.files) as server:
        reads.clear()
        for n in (1, 2, 1, 3, 1, 2):
            await read(tls, server, f"/product?n={n}")
        assert len(reads) == 4
        reads.clear()
        for _ in range(2):
            assert await read(tls, server, "/product?n=4") == "32"
        assert len(reads) == 2


async def test_maximum_ttl(database):
    config = Config({"database": database | {"cache_max_ttl": 2}})
    async with open_db(config.database) as db:
        await db.create_tables(Product)
        assert await db.all(Product, cache="2s") == []
        with pytest.raises(ValueError, match="at most"):
            await db.all(Product, cache="3s")


async def test_transaction_invalidation(database, tls, reads):
    app = await prepare(database)
    async with app.serve(**tls.files) as server:
        assert await read(tls, server) == "one"
        assert await read(tls, server, "/related") == [1, 1]
        for mode, expected, misses in (("rollback", "one", 0), ("commit", "saved", 1)):
            assert await read(tls, server, "/write?mode=" + mode) == mode
            reads.clear()
            assert await read(tls, server) == expected
            assert len(reads) == misses
        assert await read(tls, server, "/write?mode=raw") == "raw"
        reads.clear()
        assert await read(tls, server) == "saved"
        assert await read(tls, server, "/related") == [1, 1]
        assert len(reads) == 3
        assert await read(tls, server, "/write?mode=delete") == "delete"
        assert await read(tls, server, "/related") == [0, 0]


async def test_late_reader_and_commit_boundary(database, monkeypatch, reads):
    from vector2.data.batch import handler

    await prepare(database)
    async with open_db(Config({"database": database}).database) as db:
        execute = db._run
        loaded = asyncio.Event()
        resume = asyncio.Event()

        async def delay(sql, *args, **kwargs):
            result = await execute(sql, *args, **kwargs)
            if not loaded.is_set():
                loaded.set()
                await resume.wait()
            return result

        async def fetch(n):
            return (await db.all(by_id(n), cache="30s"))[0].tags[0]

        read_one = handler(fetch, "Shop.product", None, True, False)
        monkeypatch.setattr(db, "_run", delay)
        task = asyncio.create_task(read_one(1))
        await asyncio.wait_for(loaded.wait(), 3)
        async with db.transaction():
            await db.update(await db.get(Product, 1), tags=["new"])
        resume.set()
        assert await task == "new"
        assert await read_one(1) == "new"
        with pytest.raises(ValueError):
            await db.all(Product, cache="301s")
        with pytest.raises(ValueError):
            await db.all(Product, cache="0s")
        reads.clear()
        async with db.transaction():
            with pytest.raises(RuntimeError):
                async with db.transaction():
                    await db.sql(t"DELETE FROM products WHERE id=1")
                    raise RuntimeError
        assert await read_one(1) == "new"
        assert not reads


async def test_statement_type_model_and_lock(database, reads):
    from vector2.data.batch import handler

    class Alternate(Model, table="products"):
        id: int = key()
        tags: list[str]

    await prepare(database)
    async with open_db(Config({"database": database}).database) as db:
        async def fetch(select):
            return await db.all(select, cache="30s")

        load = handler(fetch, "Catalog.read", None, True, False)
        assert (await load(by_id(1)))[0].tags == ["one"]
        assert await load(query(Product).where(Product.id < 1)) == []
        assert isinstance((await load(query(Alternate).where(Alternate.id == 1)))[0], Alternate)
        for key_value in (True, 1.0):
            with pytest.raises(DatabaseError, match="does not suit the type"):
                await load(by_id(key_value))
        reads.clear()
        async with db.transaction():
            for _ in range(2):
                await load(by_id(1).lock())
        assert len(reads) == 2
        await db.update(await db.get(Product, 1), tags=["changed"])
        assert (await load(by_id(1)))[0].tags == ["changed"]


async def test_aggregate_bytes_and_separate_connections(database, reads):
    from vector2.data.batch import handler

    await prepare(database)
    settings = Config({"database": database | {"cache_bytes": 8192}}).database
    async with open_db(settings) as first, open_db(settings) as second:
        async def fetch(db, n):
            return await db.all(by_id(n), cache="30s")

        load = handler(fetch, "Catalog.read", None, True, False)
        for n in (1, 2):
            await first.update(await first.get(Product, n), tags=["x" * 1024] * 4)
        reads.clear()
        for n in (1, 1, 2, 2, 1):
            await load(first, n)
        assert len(reads) == 3  # each fits separately, the pair does not
        await load(second, 1)
        assert len(reads) == 4


@pytest.mark.parametrize("mode", ("success", "cancel", "failure"))
async def test_query_stampede_uses_one_database_statement(database, monkeypatch, reads, mode):
    from vector2.data.batch import handler

    await prepare(database)
    async with open_db(Config({"database": database}).database) as db:
        execute = db._run
        loaded = asyncio.Event()
        resume = asyncio.Event()

        async def slow(sql, *args, **kwargs):
            result = await execute(sql, *args, **kwargs)
            if not loaded.is_set():
                loaded.set()
                await resume.wait()
                if mode == "failure":
                    raise DatabaseError("test load failure")
            return result

        async def fetch(n):
            return (await db.all(by_id(n), cache="30s"))[0].tags[0]

        monkeypatch.setattr(db, "_run", slow)
        fetch = handler(fetch, "Shop.product", None, True, False)
        reads.clear()
        first = asyncio.create_task(fetch(1))
        waiters = []
        try:
            await asyncio.wait_for(loaded.wait(), 3)
            waiters = [asyncio.create_task(fetch(1)) for _ in range(999)]
            await asyncio.sleep(0)
            if mode == "cancel":
                first.cancel()
            resume.set()
            results = await asyncio.wait_for(asyncio.gather(first, *waiters, return_exceptions=True), 10)
            assert len(reads) == 1
            if mode == "failure":
                assert all(isinstance(result, DatabaseError) for result in results)
                assert await fetch(1) == "one"
                assert len(reads) == 2
            elif mode == "cancel":
                assert isinstance(results[0], asyncio.CancelledError)
                assert results[1:] == ["one"] * 999
            else:
                assert results == ["one"] * 1000
        finally:
            resume.set()
            for task in (first, *waiters):
                task.cancel()
            await asyncio.gather(first, *waiters, return_exceptions=True)
