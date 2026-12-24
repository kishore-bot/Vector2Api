"""Read routing against a streaming PostgreSQL standby, using the app role."""

import asyncio
import logging

import pytest

from vector2 import App, Db, Model, StartupError, command, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db


class Location(Model, table="db_location"):
    id: int = key()
    standby: bool
    readonly: bool
    privileged: bool


class ConflictRead(Model, table="conflict_read"):
    id: int = key()


class LongRead(Model, table="long_read"):
    id: int = key()


class Item(Model):
    id: int = key()


@unit(path="/")
class Reads:
    db: Db

    page = query(Location, replica=True, public=True).page(1)
    primary = query(Location, public=True).page(1)
    retry = query(ConflictRead, replica=True, public=True).page(1)
    native_slow = query(LongRead, replica=True, public=True).page(1)

    @query(public=True, replica=True)
    async def chosen(self) -> bool:
        row = await self.db.get(Location, 1, fresh=True)
        assert not row.privileged
        if row.standby:
            assert row.readonly
        return row.standby

    @query(public=True)
    async def normal(self) -> bool:
        return (await self.db.get(Location, 1)).standby

    @query(public=True, replica=True)
    async def guarded(self) -> bool:
        async with self.db.transaction():
            await self.db.get(Item, 1, lock=True)
            assert not (await self.db.get(Location, 1)).standby
        row, = await self.db._dicts(t"SELECT pg_is_in_recovery() AS standby")
        return row["standby"]

    @query(public=True, replica=True)
    async def cached(self) -> bool:
        with pytest.raises((TypeError, ValueError), match="replica"):
            await self.db.all(Location, cache="30s")
        return True

    @command(public=True)
    async def write(self) -> bool:
        await self.db.add(Item())
        return (await self.db.get(Location, 1)).standby

    @query(public=True, replica=True)
    async def conflict(self) -> int:
        return (await self.db.get(ConflictRead, 1)).id

    @query(public=True, replica=True)
    async def slow(self) -> int:
        return (await self.db.get(LongRead, 1)).id


def app_for(replica):
    return App(Reads, config={"database": replica.primary | {
        "replicas": [replica.standby], "replica_max_lag": 1, "statement_timeout": 15,
    }})


async def prepare(replica):
    async with open_db(Config({"database": replica.primary}).database) as db:
        await db.create_tables(Item)
        await db.add(Item())
        await db._run("""
            CREATE VIEW db_location AS SELECT 1::bigint AS id, pg_is_in_recovery() AS standby,
            current_setting('transaction_read_only')::boolean AS readonly,
            current_setting('is_superuser')::boolean AS privileged
        """, [])
        await db._run("CREATE VIEW long_read AS SELECT 1::bigint AS id FROM pg_sleep(12)", [])
        # Inject the exact server error only on the standby, without relying on VACUUM timing.
        await db._run("""
            CREATE FUNCTION conflict_id() RETURNS bigint LANGUAGE plpgsql AS $$
            BEGIN
                IF pg_is_in_recovery() THEN
                    RAISE EXCEPTION 'conflict with recovery' USING ERRCODE = '40001';
                END IF;
                RETURN 1;
            END $$
        """, [])
        await db._run("CREATE VIEW conflict_read AS SELECT conflict_id() AS id", [])
    await replica.sync()


async def get(tls, server, path):
    reply = await tls.get(server.port, "/" + path)
    assert reply.status == 200, (path, reply.body)
    return reply.json


async def routed(tls, server, standby):
    async with asyncio.timeout(10):
        while True:
            if (await get(tls, server, "chosen")) is standby:
                row, = (await get(tls, server, "page"))["rows"]
                if row["standby"] is standby:
                    assert not row["privileged"]
                    assert not standby or row["readonly"]
                    return
            await asyncio.sleep(0.1)


async def test_routes_idle_conflict_and_cancel(replica, tls):
    await prepare(replica)
    async with app_for(replica).serve(**tls.files) as server:
        await routed(tls, server, True)
        assert await get(tls, server, "normal") is False
        assert not (await get(tls, server, "primary"))["rows"][0]["standby"]
        assert await get(tls, server, "guarded") is False
        assert await get(tls, server, "cached") is True
        process = await tls.start(server.port, "/write", "-X", "POST")
        assert (await process.communicate())[0] == b"false"
        await replica.sync()
        await asyncio.sleep(1.6)
        assert await get(tls, server, "chosen") is True  # idle primary
        assert await get(tls, server, "conflict") == 1
        await routed(tls, server, True)
        assert (await get(tls, server, "retry"))["rows"] == [{"id": 1}]
        await routed(tls, server, True)

        async def sleeping():
            rows = await replica.sql("""
                SELECT count(*) AS n FROM pg_stat_activity WHERE state = 'active'
                AND query LIKE '%long_read%' AND pid <> pg_backend_pid()
            """, standby=True)
            return rows[0]["n"]

        for path in ("/slow", "/native-slow"):
            process = await tls.start(server.port, path, "--max-time", "1")
            async with asyncio.timeout(4):
                while not await sleeping():
                    await asyncio.sleep(0.03)
            await process.communicate()
            assert process.returncode == 28
            async with asyncio.timeout(4):
                while await sleeping():
                    await asyncio.sleep(0.03)


async def test_replay_lag_disconnect_and_restart(replica, tls):
    await prepare(replica)
    async with app_for(replica).serve(**tls.files) as server:
        await routed(tls, server, True)
        await replica.pause()
        await replica.sql("INSERT INTO items DEFAULT VALUES")
        await routed(tls, server, False)
        await replica.resume()
        await replica.sync()
        await routed(tls, server, True)
        await replica.disconnect()
        await routed(tls, server, False)
        await replica.reconnect()
        await replica.sync()
        await routed(tls, server, True)
        await replica.stop()
        await routed(tls, server, False)
        await replica.restart()
        await routed(tls, server, True)


async def test_startup_routing(replica, tls, caplog):
    await prepare(replica)
    settings = replica.primary | {"replicas": [f"127.0.0.1:{replica.primary['port']}"]}
    with pytest.raises(StartupError):
        async with App(Reads, config={"database": settings}).serve(**tls.files):
            pytest.fail("a primary was accepted as a replica")
    await replica.stop()
    with caplog.at_level(logging.WARNING, logger="vector2"):
        async with app_for(replica).serve(**tls.files) as server:
            for _ in range(3):
                await routed(tls, server, False)
            await asyncio.sleep(0.7)
            warnings = [record for record in caplog.records if "replica" in record.message.lower()]
            assert len(warnings) == 1
    with pytest.raises(StartupError):
        async with open_db(Config({"database": replica.primary | {"port": replica.port}}).database):
            pytest.fail("unavailable primary did not fail startup")


async def test_distribution_and_settings(replica):
    from vector2.data.replica import endpoints
    for invalid in (["host:0"], ["host:65536"], ["a", "a:5432"], [f"db-{i}" for i in range(33)]):
        with pytest.raises(ValueError):
            endpoints(invalid)
    assert endpoints(["db-read-1", "[::1]:5433"]) == [("db-read-1", 5432), ("::1", 5433)]
    # Two addresses for the same physical standby, each with an independent pool.
    settings = replica.primary | {"replicas": [replica.standby, f"localhost:{replica.port}"], "pool": 2}
    async with open_db(Config({"database": settings}).database) as db:
        group = db._replicas
        first, second = group.pick(), group.pick()
        assert first is not None and second is not None and first is not second
        assert group.pick() is first
        assert group.pick() is second
        for peer in (first, second):
            rows, _ = await peer._run("SELECT pg_is_in_recovery() AS standby", [])
            assert rows == [{"standby": True}]
