"""Admin permission and flavor gates, including guard failures and audit redaction."""

import logging

import pytest

from vector2 import App, Caller, Db, Forbidden, Model, key, query, unit, unscoped
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError
from vector2.data.db import open_db


class AdminEntry(Model, tenant=True):
    id: int = key()
    tenant_id: str


@unit(path="/")
class Reports:
    db: Db

    @query(allow="reports:read")
    async def report(self) -> str:
        with unscoped():
            return (await self.db.admin_sql(t"SHOW server_version"))[0]["server_version"]

    @query(allow="reports:read")
    async def protected(self) -> int:
        await self.db.admin_sql(t"SELECT * FROM {AdminEntry}")
        return 1

    @query(allow="reports:read")
    async def refused(self) -> int:
        with unscoped():
            try:
                await self.db.admin_sql(t"SELECT pg_sleep(0), 'private-literal-marker'")
            except DatabaseError:
                return 1
            return 0


async def test_admin_requires_own_permission_and_audits_every_attempt(database, tls, caplog):
    caplog.set_level(logging.WARNING, "vector2.audit")
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AdminEntry)
        with pytest.raises(Forbidden):
            await db.admin_sql(t"SHOW server_version")
        with pytest.raises(DatabaseError):
            await db.sql(t"SHOW server_version")
        with pytest.raises(TypeError):
            await db.sql(t"DELETE FROM {AdminEntry}", allow_all="yes")
    app = App(Reports, config={"database": database}, tokens={
        "reader": Caller("blue", "one", ("reports:read",)),
        "operator": Caller("blue", "two", ("reports:read", "db:admin")),
    })
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/report", token="reader")).status == 403
        assert (await tls.get(server.port, "/report", token="operator")).status == 200
        assert (await tls.get(server.port, "/protected", token="operator")).status == 403
        assert (await tls.get(server.port, "/refused", token="operator")).json == 1
    events = [r.getMessage() for r in caplog.records if r.getMessage().startswith("admin_sql ")]
    assert [e.split("result=")[1] for e in events] == ["denied", "denied", "ok", "failed", "failed"]
    assert all(s not in caplog.text for s in ("private-literal-marker", "pg_sleep", "server_version"))


@pytest.mark.parametrize("flavor", ["uat", "release"])
async def test_admin_requires_config_outside_dev(database, flavor):
    for explicit in (False, True):
        settings = database | ({"allow_admin_sql": True} if explicit else {})
        config = Config({"flavors": {flavor: {"database": settings}}}, flavor)
        async with open_db(config.database) as db:
            assert db._admin_sql is explicit


async def test_admin_disabled_in_dev_when_requested(database):
    config = Config({"database": database | {"allow_admin_sql": False}}, "dev")
    async with open_db(config.database) as db:
        assert not db._admin_sql
