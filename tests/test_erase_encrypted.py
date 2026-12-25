"""Personal data in encrypted and searchable fields. The databases are chosen as in test_one_orm.py."""

import base64
import contextlib
import dataclasses
import uuid
from typing import Annotated

import pytest

from test_one_orm import target
from vector2 import Access, App, Caller, Conflict, DatabaseError, Db, Model, Reply, Role, StartupError, command, key, query, unit
from vector2.config.secret import Secret
from vector2.config.settings import _test_database
from vector2.data.model import Encrypted, Searchable
from vector2.data.select import Select
from vector2.data.tenant import unscoped
from vector2.testing import TestApp
from vector2.userdata import ErasedReport, Personal, PersonalKey, UserData, UserDataCan, plan
from vector2.userdata.plan import plan_of

__all__ = ["target"]


class ErLetter(Model, table="er_letters", tenant=True):
    id: uuid.UUID = key()
    tenant_id: str
    user_id: Annotated[str, PersonalKey(erase="blank")]
    text: Annotated[str, Personal(), Encrypted()]
    title: Annotated[str, Personal(), Searchable()]


class Privacy(Role):
    can = UserDataCan.EXPORT, UserDataCan.ERASE


@unit
class Letters:
    db: Db
    data: UserData

    @query(path="/{user}/export", allow=UserDataCan.EXPORT)
    async def export(self, user: str) -> Reply:
        return await self.data.export(user)

    @command(path="/{user}/erase", allow=UserDataCan.ERASE)
    async def erase(self, user: str) -> ErasedReport:
        return await self.data.erase(user)

    @query(path="/found", allow=UserDataCan.EXPORT)
    async def found(self, words: str) -> list[str]:
        return [row.user_id for row in await self.db.all(Select(ErLetter).where(ErLetter.title.search(words)))]


@pytest.fixture(autouse=True)
def only_own_models(monkeypatch):
    """Other test files leave broken models on purpose. An app has none of those."""
    monkeypatch.setattr(plan, "plan_of", lambda models: plan_of([one for one in models if one.__module__ == __name__]))


async def test_export_opens_the_fields_and_erase_leaves_nothing(target, monkeypatch):
    monkeypatch.chdir(target.folder)
    target.settings = dataclasses.replace(target.settings, encryption_key=Secret(base64.b64encode(b"a" * 32).decode()))
    tenant = f"t{uuid.uuid4().hex[:8]}"
    async with target.open() as db:
        with contextlib.suppress(DatabaseError, Conflict):  # a server keeps its tables
            await db.create_tables(ErLetter)
        with unscoped():
            for user in ("ann", "bob"):
                await db.add(ErLetter(tenant_id=tenant, user_id=user, text=f"dear {user}", title="holiday plans"))
    token = _test_database.set(target.settings)
    try:
        app = App(Letters, config={}, provide=[Access(roles=[Privacy])],
                  tokens={"root": Caller(tenant, "root", ("privacy",))})
    finally:
        _test_database.reset(token)
    async with TestApp(app) as client:
        reply = await client.call("Letters.export", {"user": "ann"}, token="root")
        (table,) = reply.json["tables"]
        assert [row["text"] for row in table["rows"]] == ["dear ann"]
        assert sorted((await client.call("Letters.found", {"words": "holiday"}, token="root")).json) == ["ann", "bob"]
        reply = await client.call("Letters.erase", {"user": "ann"}, token="root")
        assert reply.status == 200, reply.body
        # The words are gone from the search index too.
        assert (await client.call("Letters.found", {"words": "holiday"}, token="root")).json == ["bob"]
        reply = await client.call("Letters.export", {"user": "ann"}, token="root")
        assert [(row["text"], row["title"]) for row in reply.json["tables"][0]["rows"]] == [("", "")]


def test_the_user_id_cannot_be_encrypted():
    class ErHidden(Model, tenant=True):
        id: uuid.UUID = key()
        tenant_id: str
        user_id: Annotated[str, PersonalKey(erase="delete"), Encrypted()]

    with pytest.raises(StartupError, match="cannot be Encrypted"):
        plan_of([ErHidden])
