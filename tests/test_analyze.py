"""Analyze compiled PostgreSQL pages without running user code or exposing values."""

from typing import Annotated

import pytest

from vector2 import App, Caller, Db, Model, Ref, key, query, unit
from vector2.config.settings import Config
from vector2.core.errors import CliError
from vector2.data.analyze import analyze
from vector2.data.db import open_db


class Owner(Model):
    id: int = key()


class Item(Model):
    id: int = key()
    owner: Annotated[int, Ref(Owner)]
    tenant: str
    label: str


@unit
class Shop:
    db: Db
    recent = query(Item).where(Item.tenant == Caller.tenant, Item.label == "sensitive-literal").filter(Item.owner).page(10)
    similar = query(Item).where(Item.tenant == Caller.tenant, Item.label == "another-literal").page(20)

    @query
    async def unlimited(self) -> list[Item]:
        raise AssertionError("diagnostics executed a handler")
        return await self.db.all(query(Item).where(Item.id == 1))

    @query
    async def limited(self) -> list[Item]:
        return await self.db.all(query(Item).limit(10))


async def test_analyze_pages(database):
    app = App(Shop, config={"database": database}, tokens={"demo": Caller("private-tenant")})
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Owner, Item)
        await db._run("DROP INDEX items_owner_idx", [])
        await db._run("CREATE INDEX tenant_label_idx ON items (tenant, label)", [])
        async with db.transaction(read_only=True):
            output = await analyze(db, app)
            assert "Shop.recent" in output and "Shop.similar" in output
            assert "Duplicate query shape" in output
            assert "Missing index on items.owner" in output
            assert "Missing index on items.label" in output
            assert "Missing index on items.tenant" not in output
            assert "items  sequential scans" in output
            assert "Unbounded read in Shop.unlimited" in output
            assert "Unbounded read in Shop.limited" not in output
            assert "literal" not in output and "private-tenant" not in output
            detail = await analyze(db, app, "Shop.recent")
            assert "Shop.recent" in detail and "Shop.similar" not in detail
            assert "Limit" in detail and "estimated rows" in detail
            assert "literal" not in detail and "vector_explain" not in detail
            for bad in ("Shop.unlimited", "Shop.unknown", "SELECT 'sensitive-literal'"):
                with pytest.raises(CliError, match="native page") as error:
                    await analyze(db, app, bad)
                assert "literal" not in str(error.value)
            page = next(op.page for op in app._operations if op.name == "Shop.recent")
            page.statements[0] = "SELECT 'sensitive-literal'"
            with pytest.raises(CliError, match="shape"):
                await analyze(db, app, "Shop.recent")


async def test_analyze_plain_scan_and_filter(database):
    @unit
    class Basic:
        rows = query(Item, public=True).filter(Item.label).page(5)

    app = App(Basic, config={"database": database})
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Owner, Item)
        async with db.transaction(read_only=True):
            await db._run("SET LOCAL enable_indexscan = off", [])
            output = await analyze(db, app)
            assert "Seq Scan" in output
            assert "Missing index on items.label" in output
            assert "Missing index on items.owner" not in output
