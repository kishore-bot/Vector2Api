"""Database troubleshooting against real PostgreSQL and the installed CLI."""

import asyncio
import json
import logging
import os
import subprocess

import pytest
from conftest import until
from test_dev import VECTOR

from vector2 import Model, key, query
from vector2.config.settings import Config
from vector2.data.batch import handler
from vector2.data.db import PoolTimeout, open_db


SOURCE = """
import json
import os
from vector2 import App, Model, key, query, unit

class Item(Model):
    id: int = key()
    label: str

@unit
class Shop:
    recent = query(Item, public=True).where(Item.label == "hidden_page_value").newest().page(10)
    other = query(Item, public=True).where(Item.label == "hidden_page_value").newest().page(10)

app = App(Shop, config={"database": json.loads(os.environ["TEST_VECTOR_DATABASE"])})
"""


@pytest.fixture
def cli(tmp_path):
    app = tmp_path / "app.py"
    app.write_text(SOURCE)

    async def run(settings, *args, ok=True):
        result = await asyncio.to_thread(
            subprocess.run, [VECTOR, "db", *args, "--app", str(app), "--flavor", "dev"],
            cwd=tmp_path, text=True, capture_output=True, timeout=20,
            env={**os.environ, "TEST_VECTOR_DATABASE": json.dumps(settings)},
        )
        output = result.stdout + result.stderr
        for private in (settings["password"], "hidden_page_value", "hidden_session_value"):
            if private in output:
                pytest.fail("database command printed a private value", pytrace=False)
        assert "Traceback" not in output
        assert result.returncode == (0 if ok else 1), output
        return output.lower()

    return run


async def test_primary_migrations_and_long_transaction(database, cli):
    settings = database | {"long_transaction": 0.05}
    await cli(settings, "migrate")
    report = await cli(settings, "doctor")
    assert "primary" in report and "migration" in report
    for privilege in ("superuser", "createrole", "createdb"):
        assert f"warning database role has {privilege}" in report
    assert "untracked" not in report and "long transaction" not in report
    async with open_db(Config({"database": settings}).database) as db:
        async with db.transaction():
            await db._dicts(t"SELECT 'hidden_session_value' AS value")
            await asyncio.sleep(0.1)
            busy = await cli(settings, "doctor")
            assert "warning" in busy and "long transaction" in busy
    # A missing database fails before a request could ever reach the app.
    error = await cli(settings | {"name": "missing_vector_database"}, "doctor", ok=False)
    assert "database" in error or "primary" in error


async def test_untracked_tables(database, cli):
    async with open_db(Config({"database": database}).database) as db:
        await db._run("CREATE TABLE items (id bigint PRIMARY KEY, label text NOT NULL)", [])
    report = await cli(database, "doctor")
    assert "warning" in report and "untracked" in report


async def test_analyze_and_explain_redact_filters(database, cli):
    await cli(database, "migrate")
    async with open_db(Config({"database": database}).database) as db:
        await db.sql(t"INSERT INTO items (label) SELECT n::text FROM generate_series(1, 1000) AS n")
        await db._run("ANALYZE items", [])
    report = await cli(database, "analyze")
    assert "missing index on items.label" in report
    assert "duplicate query shape" in report and "shop.recent" in report and "shop.other" in report
    plan = await cli(database, "explain", "Shop.recent")
    assert "shop.recent on items" in plan and "limit" in plan and "estimated rows" in plan
    assert "shop.other" not in plan
    error = await cli(database, "explain", "Shop.missing", ok=False)
    assert "unit.name" in error


async def test_doctor_replica(replica, cli):
    settings = replica.primary | {"replicas": [replica.standby]}
    await cli(replica.primary, "migrate")
    await replica.sync()
    healthy = await cli(settings, "doctor")
    assert "replicas available: 1/1" in healthy
    async with open_db(Config({"database": settings}).database) as db:
        standby, = db.diagnostics()["replicas"]
        assert standby["healthy"] and standby["pool"]["capacity"] == 30
    await replica.stop()
    offline = await cli(settings, "doctor")
    assert "warning" in offline and "replica" in offline and offline != healthy


class Product(Model):
    id: int = key()
    label: str


async def test_query_diagnostics_by_route(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Product)
        for value in ("hidden_first", "hidden_second"):
            await db.add(Product(label=value))

        async def fetch(label):
            return await db.all(query(Product).where(Product.label == label))

        first = handler(fetch, "Shop.first", None, True, False)
        second = handler(fetch, "Shop.second", None, True, False)
        assert len(await first("hidden_first")) == 1
        assert len(await first("hidden_second")) == 1
        assert not await second("hidden_absent")
        await db._dicts(t"SELECT 'hidden_literal' AS value")
        stats = db.diagnostics()
        assert "hidden_" not in str(stats)
        entries = [q for q in stats["queries"] if q["route"] in ("Shop.first", "Shop.second")]
        assert len(entries) == 2
        assert all(q["fingerprint"] and q["total_ms"] > 0 for q in entries)
        assert entries[0]["fingerprint"] == entries[1]["fingerprint"]
        assert stats["duplicates"][entries[0]["fingerprint"]] == ["Shop.first", "Shop.second"]
        assert {q["route"]: (q["count"], q["rows"]) for q in entries} == {
            "Shop.first": (2, 2), "Shop.second": (1, 0),
        }
        entries[0]["count"] = 99
        assert all(q["count"] < 99 for q in db.diagnostics()["queries"])


async def test_pool_pressure_timeout_and_cancellation(database, caplog):
    settings = database | {"pool": 1, "wait": 0.7, "long_transaction": 0.05}
    caplog.set_level(logging.WARNING, "vector2")
    async with open_db(Config({"database": settings}).database) as db:
        held = asyncio.Event()
        release = asyncio.Event()

        async def hold():
            async with db.transaction():
                await db._dicts(t"SELECT 'hidden_session_value' AS value")
                held.set()
                await release.wait()

        def pool():
            return db.diagnostics()["pool"]

        assert pool()["capacity"] == 1
        holder = asyncio.create_task(hold())
        try:
            await asyncio.wait_for(held.wait(), 3)
            waiter = asyncio.create_task(db._dicts(t"SELECT 1"))
            await until(lambda: pool()["waiting"] == 1, seconds=2)
            checked = pool()
            assert checked["in_use"] == 1 and checked["idle"] == 0
            waiter.cancel()
            with pytest.raises(asyncio.CancelledError):
                await waiter
            await until(lambda: pool()["waiting"] == 0, seconds=2)
            assert pool()["timeouts"] == 0
            with pytest.raises(PoolTimeout):
                await db._dicts(t"SELECT 2")
            assert pool()["timeouts"] == 1 and pool()["oldest_ms"] >= 50
            await until(lambda: "possible connection leak" in caplog.text.lower(), seconds=2)
            assert caplog.text.lower().count("pool pressure") == 1
            assert caplog.text.lower().count("possible connection leak") == 1
            assert "hidden_session_value" not in caplog.text
        finally:
            release.set()
            await holder
        await until(lambda: pool()["idle"] == 1, seconds=2)
        assert pool()["in_use"] == pool()["waiting"] == pool()["oldest_ms"] == 0
        assert await db._dicts(t"SELECT 3 AS value") == [{"value": 3}]


async def test_bounded_stats_and_failed_reads(database, monkeypatch):
    from vector2.data import monitor
    from vector2.core.errors import DatabaseError

    monkeypatch.setattr(monitor, "_LIMIT", 2)
    async with open_db(Config({"database": database}).database) as db:
        await db._dicts(t"SELECT 1 AS n")
        await db._dicts(t"SELECT 2 AS n")
        await db._dicts(t"SELECT 1 AS n")
        with pytest.raises(DatabaseError):
            await db._dicts(t"SELECT 1 / 0 AS n")
        entries = db.diagnostics()["queries"]
        assert [(q["count"], q["failures"], q["rows"]) for q in entries] == [(2, 0, 2), (1, 1, 0)]


async def test_doctor_reports_pending_and_drift(database, cli):
    await cli(database, "generate")
    assert "1 pending" in await cli(database, "doctor")
    await cli(database, "apply")
    async with open_db(Config({"database": database}).database) as db:
        await db._run("ALTER TABLE items ADD COLUMN extra text", [])
    assert "schema drift" in await cli(database, "doctor")
    assert "items.extra" in await cli(database, "schema", "diff")
