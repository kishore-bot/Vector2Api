"""Export and erase of a person's data. The databases are chosen as in test_one_orm.py."""

import contextlib
import gc
import uuid
from typing import Annotated

import pytest

from test_one_orm import target
from vector2 import App, Caller, Db, Deleted, Model, Ref, Reply, Role, Access, StartupError, command, key, query, unit
from vector2.config.settings import _test_database
from vector2.core.errors import Conflict, DatabaseError
from vector2.core.unit import MaxLen
from vector2.data.select import Select
from vector2.data.soft import with_deleted
from vector2.data.tenant import unscoped
from vector2.testing import TestApp
from vector2.userdata import ErasedReport, Personal, PersonalKey, UserData, UserDataCan, plan
from vector2.userdata.plan import plan_of

__all__ = ["target"]


@pytest.fixture(autouse=True)
def only_own_models(monkeypatch):
    """Other test files leave broken models on purpose. An app has none of those."""
    own = (__name__, "vector2.")
    monkeypatch.setattr(plan, "plan_of", lambda models: plan_of([one for one in models if one.__module__.startswith(own)]))


class UdProfile(Model, table="ud_profiles", tenant=True):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(64)]
    user_id: Annotated[str, MaxLen(64), PersonalKey(erase="blank")]
    name: Annotated[str, MaxLen(64), Personal()]
    phone: Annotated[str | None, MaxLen(32), Personal()] = None
    plan: Annotated[str, MaxLen(16)] = "free"


class UdPost(Model, table="ud_posts", tenant=True):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(64)]
    author: Annotated[str, MaxLen(64), PersonalKey(erase="delete")]
    deleted_at: Deleted = None


class UdComment(Model, table="ud_comments", tenant=True):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(64)]
    post_id: Annotated[int, Ref(UdPost), PersonalKey(erase="delete")]
    by: Annotated[str, MaxLen(64), PersonalKey(erase="delete")]


class UdBill(Model, table="ud_bills", tenant=True):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(64)]
    user_id: Annotated[str, MaxLen(64), PersonalKey(erase="keep")]
    post_id: Annotated[int | None, Ref(UdPost, on_delete="set_null")] = None


class Privacy(Role):
    can = UserDataCan.EXPORT, UserDataCan.ERASE


@unit
class People:
    db: Db
    data: UserData

    @query(path="/{user}/export", allow=UserDataCan.EXPORT)
    async def export(self, user: str) -> Reply:
        return await self.data.export(user)

    @command(path="/{user}/erase", allow=UserDataCan.ERASE)
    async def erase(self, user: str, dry_run: bool = False) -> ErasedReport:
        return await self.data.erase(user, dry_run=dry_run)

    # A mistake of an app: the permission of the route is another one.
    @command(path="/{user}/sneaky", allow="people:read")
    async def sneaky(self, user: str) -> ErasedReport:
        return await self.data.erase(user)


MODELS = (UdProfile, UdPost, UdComment, UdBill)


async def seed(db, tenant: str) -> None:
    """Ann has a profile, two posts (one soft deleted) with a comment of Bob, and a bill."""
    with unscoped():
        await db.add(UdProfile(tenant_id=tenant, user_id="ann", name="Ann", phone="+4912345", plan="pro"))
        await db.add(UdProfile(tenant_id=tenant, user_id="bob", name="Bob"))
        first = await db.add(UdPost(tenant_id=tenant, author="ann"))
        second = await db.add(UdPost(tenant_id=tenant, author="ann"))
        other = await db.add(UdPost(tenant_id=tenant, author="bob"))
        await db.add(UdComment(tenant_id=tenant, post_id=first.id, by="bob"))
        await db.add(UdComment(tenant_id=tenant, post_id=other.id, by="ann"))
        await db.add(UdComment(tenant_id=tenant, post_id=other.id, by="bob"))
        await db.add(UdBill(tenant_id=tenant, user_id="ann", post_id=first.id))
        await db.delete(second)


async def stored(db, tenant: str) -> dict[str, list]:
    """Every row of the tenant, soft-deleted ones too."""
    with unscoped(), with_deleted():
        return {m.__name__: await db.all(Select(m).where(m.tenant_id == tenant).order(m.id.asc())) for m in MODELS}


@pytest.fixture(autouse=True)
def in_the_folder(request, monkeypatch):
    """The app opens the SQLite file of the target, which is a relative name."""
    if "target" in request.fixturenames:
        monkeypatch.chdir(request.getfixturevalue("target").folder)


@contextlib.asynccontextmanager
async def world(target):
    tenant, other = (f"t{uuid.uuid4().hex[:8]}" for _ in range(2))
    users = {"root": Caller(tenant, "root", ("privacy",)), "guest": Caller(tenant, "guest", ("people:read",))}
    async with target.open() as db:
        with contextlib.suppress(DatabaseError, Conflict):  # a server keeps its tables
            await db.create_tables(*MODELS)
        await seed(db, tenant)
        await seed(db, other)
    token = _test_database.set(target.settings)
    try:
        app = App(People, config={}, provide=[Access(roles=[Privacy])], tokens=users)
    finally:
        _test_database.reset(token)
    async with TestApp(app) as client, target.open() as db:
        yield client, db, tenant, other


async def test_export_has_the_rows_of_the_person_only(target):
    async with world(target) as (client, db, tenant, other):
        reply = await client.call("People.export", {"user": "ann"}, token="root")
        assert reply.status == 200, reply.body
        assert reply.json["user_id"] == "ann"
        rows = {t["table"]: t["rows"] for t in reply.json["tables"]}
        assert {name: len(found) for name, found in rows.items()} == {
            "ud_profiles": 1, "ud_posts": 2, "ud_comments": 2, "ud_bills": 1}
        assert {row["tenant_id"] for found in rows.values() for row in found} == {tenant}


async def test_a_dry_run_counts_and_changes_nothing(target):
    async with world(target) as (client, db, tenant, other):
        before = await stored(db, tenant)
        reply = await client.call("People.erase", {"user": "ann", "dry_run": True}, token="root")
        assert reply.json["dry_run"] is True
        assert {t["table"]: (t["deleted"], t["blanked"], t["kept"]) for t in reply.json["tables"]} == {
            "ud_profiles": (0, 1, 0), "ud_posts": (2, 0, 0), "ud_comments": (2, 0, 0), "ud_bills": (0, 0, 1)}
        assert await stored(db, tenant) == before


async def test_erase_in_the_callers_tenant(target):
    async with world(target) as (client, db, tenant, other):
        untouched = await stored(db, other)
        reply = await client.call("People.erase", {"user": "ann"}, token="root")
        assert reply.status == 200, reply.body
        after = await stored(db, tenant)
        ann, bob = after["UdProfile"]
        assert (ann.name, ann.phone, ann.plan, bob.name) == ("", None, "pro", "Bob")
        # Also the soft-deleted post is gone, and Bob's comment on Ann's post.
        assert [post.author for post in after["UdPost"]] == ["bob"]
        assert [comment.by for comment in after["UdComment"]] == ["bob"]
        assert [(bill.user_id, bill.post_id) for bill in after["UdBill"]] == [("ann", None)]
        assert await stored(db, other) == untouched


async def test_the_permission_is_checked_twice(target):
    async with world(target) as (client, db, tenant, other):
        before = await stored(db, tenant)
        assert (await client.call("People.erase", {"user": "ann"}, token="guest")).status == 403
        assert (await client.call("People.export", {"user": "ann"}, token="guest")).status == 403
        assert (await client.call("People.sneaky", {"user": "ann"}, token="guest")).status == 403
        assert await stored(db, tenant) == before


# Declarations


def refused(said: str, *models) -> None:
    try:
        with pytest.raises(StartupError, match=said):
            plan_of([*MODELS, *models])
    finally:
        del models
        gc.collect()


def test_a_key_says_what_erasing_does():
    class UdSilent(Model, tenant=True):
        id: int = key()
        tenant_id: str
        user_id: Annotated[str, PersonalKey()]

    refused("Say what erasing does", UdSilent)


def test_a_reference_to_a_persons_row_says_what_happens():
    class UdTag(Model, tenant=True):
        id: int = key()
        tenant_id: str
        post_id: Annotated[int, Ref(UdPost)]

    refused("personal data", UdTag)

    class UdStays(Model, tenant=True):
        id: int = key()
        tenant_id: str
        post_id: Annotated[int, Ref(UdPost), PersonalKey(erase="keep")]

    refused("cannot stay", UdStays)


def test_other_mistakes():
    class UdGlobal(Model):
        id: int = key()
        user_id: Annotated[str, PersonalKey(erase="delete")]

    refused("no tenant", UdGlobal)

    class UdNoKey(Model, tenant=True):
        id: int = key()
        tenant_id: str
        email: Annotated[str, Personal()]

    refused("no PersonalKey", UdNoKey)

    class UdUnique(Model, tenant=True, unique=[]):
        id: int = key()
        tenant_id: str
        user_id: Annotated[str, PersonalKey(erase="blank")]
        born: Annotated[int, Personal()]

    refused("say what to write", UdUnique)

    class UdEmpty(Model, tenant=True):
        id: int = key()
        tenant_id: str
        user_id: Annotated[str, PersonalKey(erase="blank")]

    refused("needs one", UdEmpty)
