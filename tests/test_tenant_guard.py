"""Tenant declaration, explicit maintenance and SQL boundaries."""

import asyncio
import logging
from collections.abc import AsyncIterator
from typing import Annotated, Literal

import pytest

from vector2 import App, Caller, Db, Forbidden, Model, Ref, StartupError, key, query, stream, unit, unscoped
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data.model import meta_of
from vector2.data.page import plan_page


class GuardRecord(Model, tenant="org"):
    id: int = key()
    org: str
    note: str


@unit(path="/")
class Records:
    db: Db

    @stream(allow="notes:read")
    async def notes(self) -> AsyncIterator[str]:
        for item in await self.db.all(GuardRecord):
            yield item.note


async def test_stream_and_fixed_permissions(database, tls):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(GuardRecord)
        with unscoped():
            await db.add(GuardRecord(org="blue", note="visible"))
            await db.add(GuardRecord(org="green", note="hidden"))
    app = App(Records, config={"database": database}, tokens={
        "yes": Caller("blue", "alice", ("notes:read",)), "no": Caller("blue", "bob")
    })
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/notes", token="no")).status == 403
        answer = await tls.get(server.port, "/notes", token="yes")
        assert answer.status == 200 and answer.body.strip() == '"visible"'


def test_bad_permission_declarations():
    with pytest.raises(StartupError):
        query(GuardRecord, allow="read", public=True)
    with pytest.raises(StartupError):
        query(GuardRecord, allow="bad name")
    with pytest.raises(ValueError):
        Caller("blue", "alice", ("x",) * 65)


def test_model_requires_real_tenant_column():
    with pytest.raises(StartupError, match="tenant_id"):
        class Missing(Model, tenant=True):
            id: int = key()

    with pytest.raises(StartupError, match="non-null str"):
        class Wrong(Model, tenant=True):
            id: int = key()
            tenant_id: str | None

    with pytest.raises(StartupError, match="supplies"):
        class Guessed(Model, tenant=True):
            id: int = key()
            tenant_id: str = "default"

    with pytest.raises(StartupError, match="non-null str"):
        class Limited(Model, tenant=True):
            id: int = key()
            tenant_id: Literal["blue", "green"]

    with pytest.raises(StartupError, match="caller"):
        plan_page(query(GuardRecord, public=True).page(10), "Records.all", True)

    class GlobalRecord(Model):
        id: int = key()
        item: Annotated[int, Ref(GuardRecord)]

    meta = meta_of(GlobalRecord)
    with pytest.raises(StartupError, match="global"):
        meta.target(meta.columns["item"])

    class Cascade(Model, tenant=True):
        id: int = key()
        tenant_id: str
        parent: Annotated[int, Ref(GlobalRecord, on_delete="cascade")]

    meta = meta_of(Cascade)
    with pytest.raises(StartupError, match="restrict"):
        meta.target(meta.columns["parent"])


async def test_maintenance_cannot_escape_or_log_values(database, caplog):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(GuardRecord)
        caplog.set_level(logging.WARNING, "vector2.audit")
        with unscoped():
            row = await db.add(GuardRecord(org="blue", note="private-row-marker"))
            await db._run("CREATE VIEW guard_alias AS SELECT * FROM guard_records", [])
            with unscoped():
                assert (await db._dicts(t"SELECT note FROM guard_alias"))[0]["note"] == row.note
            assert await db.count(GuardRecord) == 1
            with pytest.raises(Forbidden):
                await asyncio.create_task(db.get(GuardRecord, row.id))
        with pytest.raises(Forbidden):
            await db.get(GuardRecord, row.id)
        for statement in (t"SELECT * FROM {GuardRecord}", t'SELECT * FROM "guard_records"',
                          t"SELECT * FROM guard_alias"):
            with pytest.raises(Forbidden, match="unscoped"):
                await db._dicts(statement)
        with pytest.raises(RuntimeError):
            with unscoped():
                raise RuntimeError("maintenance aborted")
        with pytest.raises(Forbidden):
            await db.count(GuardRecord)
    assert len([event for event in caplog.records if event.name == "vector2.audit"]) == 3
    assert "private-row-marker" not in caplog.text
