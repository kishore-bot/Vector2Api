"""Tenant and global uniqueness in PostgreSQL, including reviewed upgrades."""

import sys
from typing import Annotated

import pytest

from test_auth import auth_material, provider
from test_tenants import call
from vector2 import App, Conflict, Db, Model, Unique, command, key, unscoped, unit
from vector2.cli.load import load_app
from vector2.config.settings import Config
from vector2.core.errors import CliError, DatabaseError
from vector2.data.db import open_db
from vector2.data.migrate import run
from vector2.data.migrate.catalog import catalog


class TenantHandle(Model, tenant=True):
    id: int = key()
    tenant_id: str
    handle: Annotated[str, Unique()]
    serial: Annotated[str, Unique(across_tenants=True)]


class WorkspaceAlias(Model, tenant="workspace", unique=[("region", "alias")]):
    id: int = key()
    workspace: str
    code: Annotated[str, Unique()]
    region: str
    alias: str


@unit(path="/")
class Handles:
    db: Db

    @command(allow="handles:write")
    async def create(self, handle: str, serial: str) -> TenantHandle:
        return await self.db.add(TenantHandle(handle=handle, serial=serial))


def unique_rules(schema, table):
    return {rule for rule in schema[table]["rules"].values() if rule.startswith("UNIQUE ")}


async def test_tenant_and_global_uniqueness_over_http(database, provider, tls):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(TenantHandle)
        assert unique_rules(await catalog(db, {"tenant_handles"}), "tenant_handles") == {
            "UNIQUE (tenant_id, handle)", "UNIQUE (serial)",
        }

    app = App(Handles, config=provider.config() | {"database": database})
    blue = provider.token(tenant="blue", permissions=["handles:write"])
    green = provider.token(tenant="green", permissions=["handles:write"])
    async with app.serve(**tls.files) as server:
        for token, tenant, serial in ((blue, "blue", "one"), (green, "green", "two")):
            made = await call(tls, server, "/create", token, handle="shared", serial=serial)
            assert made.status == 200
            assert made.json["tenant_id"] == tenant

        for token, handle, serial, message in (
            (blue, "shared", "three", "this handle is already taken"),
            (green, "different", "one", "this serial is already taken"),
        ):
            duplicate = await call(tls, server, "/create", token, handle=handle, serial=serial)
            assert duplicate.status == 409
            assert duplicate.error == "E_CONFLICT"
            assert duplicate.json["error"]["message"] == message


async def test_custom_tenant_column_and_composite_unique(database):
    async with open_db(Config({"database": database}).database) as db:
        with unscoped():
            await db.create_tables(WorkspaceAlias)
            schema = await catalog(db, {"workspace_aliases"})
            assert unique_rules(schema, "workspace_aliases") == {
                "UNIQUE (workspace, code)", "UNIQUE (workspace, region, alias)",
            }
            for workspace in ("blue", "green"):
                await db.add(WorkspaceAlias(workspace=workspace, code="shared", region="east", alias="main"))
            await db.add(WorkspaceAlias(workspace="blue", code="separate", region="west", alias="main"))
            with pytest.raises(Conflict, match="^this code is already taken$"):
                await db.add(WorkspaceAlias(workspace="blue", code="shared", region="east", alias="other"))
            with pytest.raises(Conflict, match="^this region and alias is already taken$"):
                await db.add(WorkspaceAlias(workspace="green", code="new", region="east", alias="main"))


async def test_reviewed_migration_replaces_global_unique(database, tmp_path, monkeypatch):
    path = tmp_path / "tenant_unique_upgrade.py"
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setitem(sys.modules, path.stem, None)

    def project(unique_options):
        path.write_text(
            "from typing import Annotated\n"
            "from vector2 import App, Model, Unique, key, query, unit\n"
            "class Handle(Model, tenant=True, table='upgraded_handles'):\n"
            "    id: int = key()\n"
            "    tenant_id: str\n"
            f"    handle: Annotated[str, Unique({unique_options})]\n"
            "@unit\nclass Handles:\n"
            "    @query(public=True)\n    async def ready(self) -> bool: return True\n"
            "app = App(Handles, config={})\n"
        )
        app = load_app(str(path))
        app._config = Config({"database": database})
        return app

    legacy = project("across_tenants=True")
    await run(legacy, tmp_path, "dev")
    async with open_db(legacy._config.database) as db:
        with unscoped():
            await db.sql(t"INSERT INTO upgraded_handles (id, tenant_id, handle) VALUES (1, 'blue', 'shared'), (2, 'green', 'keep')")
            with pytest.raises(DatabaseError) as duplicate:
                await db.sql(t"INSERT INTO upgraded_handles (id, tenant_id, handle) VALUES (3, 'green', 'shared')")
            assert duplicate.value.code == "23505"

    upgraded = project("")
    await run(upgraded, tmp_path, "generate")
    review = await run(upgraded, tmp_path, "inspect")
    assert "DROP CONSTRAINT" in review and "UNIQUE (tenant_id, handle)" in review
    with pytest.raises(CliError, match="--approve"):
        await run(upgraded, tmp_path, "apply")
    await run(upgraded, tmp_path, "apply", approve=review.rsplit("--approve ", 1)[1])
    assert "2 applied, 0 pending\nModels match the database" in await run(upgraded, tmp_path, "status")

    async with open_db(upgraded._config.database) as db:
        with unscoped():
            assert await db._dicts(t"SELECT * FROM upgraded_handles ORDER BY id") == [
                {"id": 1, "tenant_id": "blue", "handle": "shared"},
                {"id": 2, "tenant_id": "green", "handle": "keep"},
            ]
            await db.sql(t"INSERT INTO upgraded_handles (id, tenant_id, handle) VALUES (3, 'green', 'shared')")
            with pytest.raises(DatabaseError) as duplicate:
                await db.sql(t"INSERT INTO upgraded_handles (id, tenant_id, handle) VALUES (4, 'green', 'shared')")
            assert duplicate.value.code == "23505"
