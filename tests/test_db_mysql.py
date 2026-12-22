"""The MySQL adapter. Tests that need no server run everywhere. The rest run only
when VECTOR_TEST_MYSQL holds a URL such as mysql://user:password@host:3306/dbname
(the user needs rights to create and drop the table port_mysql_orders in that
database). The server tests use tls = "off", for a local server only."""

import contextlib
import os
import urllib.parse
from datetime import UTC, datetime

import pytest

from vector2.config.secret import Secret
from vector2.config.settings import Config, DatabaseSettings
from vector2.core.errors import Conflict, Forbidden, Invalid, StartupError
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.model import Model, key, now, version
from vector2.data.port import ddl
from vector2.data.port.mysql import MYSQL, _begin
from vector2.data.port.sql import Params
from vector2.data.select import Select

URL = os.environ.get("VECTOR_TEST_MYSQL", "")


class PortMyOrder(Model, table="port_mysql_orders", tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    number: str
    state: str = "open"
    amount: int = 0
    created: datetime = now()
    row_version: int = version()


@contextlib.contextmanager
def as_tenant(tenant):
    request = batch._Request("test", Caller(tenant), False, set())
    token = batch._request.set(request)
    try:
        yield
    finally:
        batch._request.reset(token)


def where(*conditions):
    return Select(PortMyOrder).where(*conditions)


def settings_from_url(url: str) -> DatabaseSettings:
    parts = urllib.parse.urlsplit(url)
    return DatabaseSettings(
        name=parts.path.lstrip("/"),
        kind="mysql",
        user=urllib.parse.unquote(parts.username or ""),
        password=Secret(urllib.parse.unquote(parts.password)) if parts.password else None,
        host=parts.hostname or "127.0.0.1",
        port=parts.port or 3306,
        tls="off",
    )


# Tests that need no server.


def test_mysql_table_text_is_bounded_where_indexed():
    statements = ddl.create_statements([PortMyOrder], MYSQL)
    table = next(s for s in statements if s.startswith('CREATE TABLE "port_mysql_orders"'))
    assert '"id" BIGINT NOT NULL AUTO_INCREMENT' in table
    assert '"number" VARCHAR(255) NOT NULL' in table
    assert '"state" TEXT NOT NULL' in table
    assert '"created" DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6)' in table
    assert "PRIMARY KEY" in table and "UNIQUE" in table


def test_placeholders_are_percent_s_and_percent_is_escaped():
    params = Params()
    text = f"SELECT 'a%' AS x WHERE {params(1)} = {params(2)}"
    sql, values = MYSQL.bind(text, params.values)
    assert sql == "SELECT 'a%%' AS x WHERE %s = %s"
    assert values == [1, 2]


def test_transaction_statements():
    assert _begin(None, False) == ["START TRANSACTION"]
    assert _begin("serializable", True) == ["SET TRANSACTION ISOLATION LEVEL SERIALIZABLE", "START TRANSACTION READ ONLY"]


def test_tls_is_required_in_release_flavor(tmp_path):
    source = tmp_path / "vector.toml"
    source.write_text('[database]\nkind = "mysql"\nname = "shop"\nuser = "app"\ntls = "off"\n', encoding="utf-8")
    with pytest.raises(StartupError, match="MySQL in the release flavor needs TLS"):
        Config(source, flavor="release")


# Tests that need a server.


async def fresh(db):
    """Drops the test table, so that create_tables can make it again."""
    await db._statement("DROP TABLE IF EXISTS port_mysql_orders", [])
    await db.create_tables(PortMyOrder)


@pytest.mark.skipif(not URL, reason="set VECTOR_TEST_MYSQL to run against a MySQL server")
async def test_mysql_roundtrip_tenant_and_injection(tmp_path):
    async with open_db(settings_from_url(URL), tmp_path) as db:
        await fresh(db)
        hostile = "x'); DROP TABLE port_mysql_orders; --"
        with as_tenant("acme"):
            order = await db.add(PortMyOrder(tenant_id=None, number=hostile))
            assert order.tenant_id == "acme"
            assert (await db.get(PortMyOrder, order.id)).number == hostile
            assert await db.count(where(PortMyOrder.number == hostile)) == 1
            with pytest.raises(Forbidden):
                await db.sql(t"SELECT * FROM {PortMyOrder}")
        with as_tenant("globex"):
            assert await db.count(PortMyOrder) == 0
            with pytest.raises(Invalid):
                await db.add(PortMyOrder(tenant_id="acme", number="x"))


@pytest.mark.skipif(not URL, reason="set VECTOR_TEST_MYSQL to run against a MySQL server")
async def test_mysql_versions_and_transactions(tmp_path):
    async with open_db(settings_from_url(URL), tmp_path) as db:
        await fresh(db)
        with as_tenant("acme"):
            with pytest.raises(RuntimeError):
                async with db.transaction():
                    await db.add(PortMyOrder(tenant_id=None, number="T-1"))
                    raise RuntimeError("stop")
            assert await db.count(PortMyOrder) == 0
            order = await db.add(PortMyOrder(tenant_id=None, number="V-1", amount=3))
            first = await db.get(PortMyOrder, order.id)
            second = await db.get(PortMyOrder, order.id)
            await db.update(first, state="done")
            with pytest.raises(Conflict):
                await db.update(second, state="late")
            changed = await db.change(PortMyOrder, order.id, PortMyOrder.amount.decrement(2, least=0))
            assert changed.amount == 1
            assert datetime.now(UTC) > changed.created
