"""The SQLite adapter: the same `Db` and `Repo[T]` surface, tenant isolation
enforced by the adapter, the SQL guard, and the feature report. Needs only the
standard library."""

import contextlib
from dataclasses import dataclass
from datetime import datetime
from typing import Literal

import pytest

from vector2 import Model, NotFound, StartupError
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import Conflict, DatabaseError, Forbidden, Invalid, VectorError
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.model import key, now, version
from vector2.data.port import features, report
from vector2.data.repo import Repo
from vector2.data.select import Select
from vector2.data.tenant import unscoped


def where(*conditions):
    """A query over PortOrder with these conditions."""
    return Select(PortOrder).where(*conditions)


class PortOrder(Model, table="port_sqlite_orders", tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    number: str
    state: str = "open"
    amount: int = 0
    created: datetime = now()
    row_version: int = version()


@contextlib.contextmanager
def as_tenant(tenant):
    """Makes a database request for this tenant, as the server does for a route."""
    request = batch._Request("test", Caller(tenant), False, set())
    token = batch._request.set(request)
    try:
        yield
    finally:
        batch._request.reset(token)


@pytest.fixture
def settings(tmp_path):
    return DatabaseSettings(name="app.db", kind="sqlite")


async def test_settings_rules():
    with pytest.raises(ValueError, match="needs user"):
        DatabaseSettings(name="shop", kind="mysql")
    with pytest.raises(ValueError, match="PostgreSQL only"):
        DatabaseSettings(name="shop", kind="sqlite", replicas=["h1"])
    assert DatabaseSettings(name="app.db", kind="sqlite").user == ""


async def test_roundtrip_and_tenant_isolation(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            order = await db.add(PortOrder(tenant_id=None, number="A-1"))
            assert order.tenant_id == "acme" and order.id == 1
            assert order.created.tzinfo is not None
            assert (await db.get(PortOrder, order.id)).number == "A-1"
        with as_tenant("globex"):
            assert await db.find(PortOrder, order.id) is None
            with pytest.raises(NotFound):
                await db.get(PortOrder, order.id)
            assert await db.count(PortOrder) == 0


async def test_add_refuses_a_tenant_from_the_caller(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"), pytest.raises(Invalid, match="leave the tenant field empty"):
            await db.add(PortOrder(tenant_id="globex", number="X"))


async def test_raw_sql_on_a_tenant_table_is_refused(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            await db.add(PortOrder(tenant_id=None, number="A-1"))
            with pytest.raises(Forbidden, match="unscoped"):
                await db.sql(t"SELECT * FROM {PortOrder}")
            with pytest.raises(Forbidden):
                await db.sql(t"UPDATE {PortOrder} SET {PortOrder.state} = 'x' WHERE 1 = 1")
            with unscoped():
                rows = await db._dicts(t"SELECT count(*) AS n FROM {PortOrder}")
            assert rows[0]["n"] == 1


async def test_tenant_predicate_cannot_be_bypassed_by_a_quoted_name(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"), pytest.raises(Forbidden):
            await db.sql(t'SELECT * FROM "port_sqlite_orders"')


async def test_guard_refuses_stacked_and_unsafe_statements(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        refused = [
            t"SELECT 1; DROP TABLE port_sqlite_orders",
            t"SELECT 1 -- comment",
            t"PRAGMA table_info(port_sqlite_orders)",
            t"ATTACH DATABASE 'x.db' AS x",
            t"DELETE FROM {PortOrder}",
            t"UPDATE {PortOrder} SET {PortOrder.amount} = 1",
        ]
        with unscoped():
            for statement in refused:
                with pytest.raises(DatabaseError, match="SQL guard"):
                    await db.sql(statement)


async def test_values_are_parameters_not_sql(tmp_path, settings):
    hostile = "x'); DROP TABLE port_sqlite_orders; --"
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            await db.add(PortOrder(tenant_id=None, number=hostile))
            found = await db.all(where(PortOrder.number == hostile))
            assert [row.number for row in found] == [hostile]
            assert await db.count(PortOrder) == 1
            # A value that looks like an operator is only a string.
            assert await db.count(where(PortOrder.number == "%")) == 0
            assert await db.count(where(PortOrder.number.contains("%"))) == 0


async def test_version_conflict_and_change_bounds(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            order = await db.add(PortOrder(tenant_id=None, number="V-1", amount=3))
            first = await db.get(PortOrder, order.id)
            second = await db.get(PortOrder, order.id)
            await db.update(first, state="done")
            with pytest.raises(Conflict, match="changed by somebody else"):
                await db.update(second, state="late")
            with pytest.raises(Conflict, match="not enough left"):
                await db.change(PortOrder, order.id, PortOrder.amount.decrement(5, least=0))
            changed = await db.change(PortOrder, order.id, PortOrder.amount.decrement(2, least=0))
            assert changed.amount == 1


async def test_transaction_rolls_back_all_of_it(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            with pytest.raises(RuntimeError):
                async with db.transaction():
                    await db.add(PortOrder(tenant_id=None, number="T-1"))
                    raise RuntimeError("stop")
            assert await db.count(PortOrder) == 0
            async with db.transaction():
                await db.add(PortOrder(tenant_id=None, number="T-2"))
                with contextlib.suppress(RuntimeError):
                    async with db.transaction():
                        await db.add(PortOrder(tenant_id=None, number="T-3"))
                        raise RuntimeError("inner only")
            assert await db.count(PortOrder) == 1


async def test_locks_and_postgres_only_features_are_refused(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            order = await db.add(PortOrder(tenant_id=None, number="L-1"))
            async with db.transaction():
                with pytest.raises(DatabaseError, match="row locks|does not support"):
                    await db.find(PortOrder, order.id, lock=True)
            with pytest.raises(DatabaseError, match="cache"):
                await db.all(PortOrder, cache="30s")
            with pytest.raises(DatabaseError, match="PostgreSQL-only"):
                await db._run("SELECT 1", [])


async def test_repo_over_sqlite(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        orders = Repo[PortOrder]()
        orders.db = db
        with as_tenant("acme"):
            await orders.add_all([PortOrder(tenant_id=None, number="R-1"), PortOrder(tenant_id=None, number="R-2", state="done")])
            assert await orders.count(state="open") == 1
            assert await orders.exists(number="R-2")
            assert [o.number for o in await orders.find(state="open").all()] == ["R-1"]
            row = await orders.find(number="R-1").first()
            await orders.remove(row)
            assert await orders.count() == 1


async def test_in_and_null_conditions(tmp_path, settings):
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            await db.add(PortOrder(tenant_id=None, number="N-1", amount=1))
            await db.add(PortOrder(tenant_id=None, number="N-2", amount=9))
            assert await db.count(where(PortOrder.amount.in_([1, 2]))) == 1
            assert await db.count(where(PortOrder.amount.in_([]))) == 0
            assert await db.count(where(PortOrder.amount != 1)) == 1


async def test_feature_report_lists_what_sqlite_lacks(tmp_path, settings):
    text = features.report("sqlite")
    assert "Missing lock_for_update" in text and "Missing replicas" in text
    assert "weaker than PostgreSQL row-level security" in text
    with pytest.raises(DatabaseError, match="does not support"):
        features.require("sqlite", "lock_for_update")
    lines = await report(settings, tmp_path, "doctor")
    assert "Connected" in lines
    assert "not available for sqlite" in await report(settings, tmp_path, "explain")


async def test_missing_file_folder_is_a_startup_error(tmp_path):
    bad = DatabaseSettings(name="missing-folder/app.db", kind="sqlite")
    with pytest.raises(StartupError, match="sqlite cannot open"):
        async with open_db(bad, tmp_path):
            pass


async def test_search_without_case_folds_ascii_only(tmp_path, settings):
    """SQLite's LIKE folds ASCII letters only. "Ä" and "ä" stay different."""
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            await db.add(PortOrder(tenant_id=None, number="Ärger"))
            assert await db.count(where(PortOrder.number.icontains("RGER"))) == 1
            assert await db.count(where(PortOrder.number.icontains("ärger"))) == 0
            assert await db.count(where(PortOrder.number.istarts_with("ärg"))) == 0


async def test_errors_say_what_to_write_instead(tmp_path, settings):
    from vector2.core.unit import Caller as CallerClass

    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            with pytest.raises(TypeError, match="write the tenant as a value"):
                await db.sql(t"SELECT 1 WHERE {CallerClass.tenant} = 'x'")
            with pytest.raises(VectorError, match="Write db.update"):
                await db.sql(t"UPDATE port_sqlite_orders SET amount = 5 WHERE id = 1")


async def test_rows_of_handwritten_sql_are_typed_objects(tmp_path, settings):
    @dataclass
    class Line:
        number: str
        created: datetime
        paid: bool
        state: Literal["open", "done"]
        note: str | None = None

    async with open_db(settings, tmp_path) as db:
        await db.create_tables(PortOrder)
        with as_tenant("acme"):
            order = await db.add(PortOrder(tenant_id=None, number="A-1"))
        with unscoped():
            assert await db.sql(t"SELECT * FROM {PortOrder}", PortOrder) == [order]
            (line,) = await db.sql(t"SELECT number, created, amount = 0 AS paid, state FROM {PortOrder}", Line)
            assert line == Line("A-1", order.created, True, "open")
            for statement in (t"SELECT * FROM {PortOrder} WHERE 1 = 2", t"SELECT count(*) AS n FROM {PortOrder}"):
                with pytest.raises(TypeError, match="say which class the rows are"):
                    await db.sql(statement)
            with pytest.raises(TypeError, match="is not a dataclass"):
                await db.sql(t"SELECT number FROM {PortOrder}", dict)
            for statement, message in [
                (t"SELECT number FROM {PortOrder}", "column created: the class needs it"),
                (t"SELECT number, 1 AS other FROM {PortOrder}", "column other: the class has no such field"),
                (t"SELECT NULL AS number FROM {PortOrder}", "column number: is NULL"),
                (t"SELECT 'x' AS created FROM {PortOrder}", "column created: has another type"),
                (t"SELECT 'lost' AS state FROM {PortOrder}", "column state: has another type"),
            ]:
                with pytest.raises(DatabaseError, match=message):
                    await db.sql(statement, Line)
            assert await db.sql(t"UPDATE {PortOrder} SET amount = 5 WHERE number = 'A-1'") == []
