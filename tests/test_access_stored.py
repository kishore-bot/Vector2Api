"""Roles in the database, on every database. The servers are chosen as in test_one_orm.py."""

import asyncio
import contextlib
import uuid
from dataclasses import dataclass

import pytest

from test_one_orm import target
from vector2 import (
    SIGNED_IN,
    Access,
    AccessCan,
    App,
    Caller,
    Can,
    Model,
    Role,
    StartupError,
    StoredRoles,
    command,
    key,
    query,
    unit,
)
from vector2.authz import AccessEntry, RoleInfo
from vector2.authz.stored import AccessChange, AccessGrant, AccessMember, AccessRole
from vector2.config.settings import _test_database
from vector2.core.errors import Conflict, DatabaseError
from vector2.data import batch
from vector2.data.db import DatabaseDown
from vector2.data.select import Select
from vector2.testing import TestApp

__all__ = ["target"]
FAST = 0.3


class DocCan(Can):
    READ = "docs:read"
    WRITE = "docs:write"
    PURGE = Can("docs:purge", fresh=True)


class Reader(Role):
    can = DocCan.READ


class Manager(Reader):
    can = AccessCan.MANAGE, DocCan.WRITE


class Root(Manager):
    can = DocCan.PURGE


@dataclass
class NewRole:
    name: str
    permissions: list[str]


@unit
class Docs:
    access: Access

    @query(path="/", allow=DocCan.READ)
    def read(self) -> str:
        return "read"

    @query(path="/write", allow=DocCan.WRITE)
    def write(self) -> str:
        return "write"

    @query(path="/purge", allow=DocCan.PURGE)
    async def purge(self) -> str:
        return "purge"

    # Only SIGNED_IN, so that the tests see the checks of Access itself.
    @command(path="/roles", allow=SIGNED_IN)
    async def add_role(self, body: NewRole) -> RoleInfo:
        return await self.access.add_role(body.name, body.permissions)

    @command(path="/roles/{name}", method="PUT", allow=SIGNED_IN)
    async def change_role(self, name: str, body: list[str]) -> RoleInfo:
        return await self.access.change_role(name, body)

    @command(path="/roles/{name}", method="DELETE", allow=SIGNED_IN)
    async def remove_role(self, name: str) -> None:
        await self.access.remove_role(name)

    @command(path="/users/{user}/{role}", allow=SIGNED_IN)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)

    @command(path="/users/{user}/{role}", method="DELETE", allow=SIGNED_IN)
    async def take(self, user: str, role: str) -> None:
        await self.access.take(user, role)

    @query(path="/roles", allow=SIGNED_IN)
    async def roles(self) -> list[RoleInfo]:
        return await self.access.list_roles()

    @query(path="/users/{user}", allow=SIGNED_IN)
    async def of(self, user: str) -> list[str]:
        return await self.access.roles_of(user)


class World:
    """One app with users of a tenant that no other test has."""

    def __init__(self, target, refresh: float):
        self.tenant, self.other = (f"t{uuid.uuid4().hex[:10]}" for _ in range(2))
        users = {name: Caller(self.tenant, name) for name in ("ann", "bob", "cid", "dan")}
        users |= {"root": Caller(self.tenant, "root", ("root",)), "mallory": Caller(self.other, "mallory", ("root",)),
                  "ann-there": Caller(self.other, "ann")}
        self.access = Access(roles=[Reader, Manager, Root], stored=StoredRoles(refresh=refresh))
        token = _test_database.set(target.settings)
        try:
            self.app = App(Docs, config={}, provide=[self.access], tokens=users)
        finally:
            _test_database.reset(token)

    async def __call__(self, name, who, data=None, /, **values):
        options = {} if data is None else {"data": data}
        reply = await self.test.call(f"Docs.{name}", values, token=who, timeout=20, **options)
        if reply.status in (200, 204):
            return reply.json if reply.body else None
        return reply.status

    async def until(self, name, who, wanted):
        """Waits for the refresh of the roles."""
        for _ in range(100):
            if (found := await self(name, who)) == wanted:
                return
            await asyncio.sleep(0.05)
        raise AssertionError(f"{name} of {who} stayed {found!r}, not {wanted!r}")

    async def ok(self, name, who, data=None, /, **values):
        found = await self(name, who, data, **values)
        assert not isinstance(found, int), (name, who, found)


async def tables(target) -> None:
    async with target.open() as db:
        # A server keeps its tables between the tests.
        with contextlib.suppress(DatabaseError, Conflict):
            await db.create_tables(*StoredRoles.models)


@contextlib.asynccontextmanager
async def world(target, monkeypatch, refresh=FAST):
    monkeypatch.chdir(target.folder)
    await tables(target)
    made = World(target, refresh)
    async with TestApp(made.app) as made.test:
        yield made


async def test_an_admin_adds_roles_while_the_app_runs(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        assert await go("read", "ann") == 403
        await go.ok("add_role", "root", {"name": "helper", "permissions": ["docs:read", "docs:write"]})
        await go.ok("give", "root", user="ann", role="helper")
        await go.until("read", "ann", "read")
        assert await go("write", "ann") == "write"
        assert await go("read", "bob") == 403
        assert await go("read", "ann-there") == 403  # the same user id in another tenant
        assert await go("of", "root", user="ann") == ["helper"]
        assert (await go("roles", "root"))[-1] == {"name": "helper", "permissions": ["docs:read", "docs:write"],
                                                   "fixed": False}
        await go.ok("change_role", "root", ["docs:read"], name="helper")
        await go.until("write", "ann", 403)
        assert await go("read", "ann") == "read"
        await go.ok("remove_role", "root", name="helper")
        await go.until("read", "ann", 403)
        assert await go("of", "root", user="ann") == []
        # Given again under the same name, the old members do not come back.
        await go.ok("add_role", "root", {"name": "helper", "permissions": ["docs:read"]})
        await asyncio.sleep(3 * FAST)
        assert await go("read", "ann") == 403


async def test_nobody_can_give_or_change_more_than_they_have(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.ok("give", "root", user="bob", role="manager")
        await go.ok("add_role", "root", {"name": "cleaner", "permissions": ["docs:purge"]})
        await go.until("write", "bob", "write")
        assert await go("give", "bob", user="bob", role="root") == 403
        assert await go("give", "bob", user="cid", role="cleaner") == 403
        assert await go("add_role", "bob", {"name": "mine", "permissions": ["docs:purge"]}) == 403
        assert await go("change_role", "bob", ["docs:read"], name="cleaner") == 403
        assert await go("remove_role", "bob", name="cleaner") == 403
        await go.ok("add_role", "bob", {"name": "own", "permissions": ["docs:write"]})
        assert await go("change_role", "bob", ["docs:write", "docs:purge"], name="own") == 403
        await go.ok("give", "root", user="cid", role="cleaner")
        assert await go("take", "bob", user="cid", role="cleaner") == 403
        # Without access:manage nothing works, whatever else the user can do.
        for call in (go("add_role", "cid", {"name": "x", "permissions": ["docs:purge"]}), go("roles", "cid"),
                     go("give", "cid", user="cid", role="cleaner"), go("of", "cid", user="bob"),
                     go("take", "cid", user="bob", role="manager"), go("remove_role", "cid", name="own")):
            assert await call == 403


async def test_other_tenants_are_out_of_reach(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.ok("add_role", "root", {"name": "helper", "permissions": ["docs:read"]})
        assert [role["name"] for role in await go("roles", "mallory") if not role["fixed"]] == []
        assert await go("change_role", "mallory", ["docs:write"], name="helper") == 404
        assert await go("remove_role", "mallory", name="helper") == 404
        assert await go("give", "mallory", user="ann", role="helper") == 404
        await go.ok("add_role", "mallory", {"name": "helper", "permissions": ["docs:write"]})
        await go.ok("give", "mallory", user="ann", role="helper")
        await go.until("write", "ann-there", "write")
        assert (await go("read", "ann"), await go("write", "ann")) == (403, 403)


async def test_wrong_input_is_refused(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        for name, permissions, status in (("ok", ["docs:nothing"], 400), ("ok", [], 400), ("With Space", ["docs:read"], 400),
                                          ("root", ["docs:read"], 409)):
            assert await go("add_role", "root", {"name": name, "permissions": permissions}) == status, name
        await go.ok("add_role", "root", {"name": "ok", "permissions": ["docs:read", "docs:read"]})
        assert await go("add_role", "root", {"name": "ok", "permissions": ["docs:read"]}) == 409
        assert await go("give", "root", user="ann", role="missing") == 404
        assert await go("take", "root", user="ann", role="ok") == 404
        assert await go("change_role", "root", ["docs:read"], name="root") == 409
        await go.ok("give", "root", user="ann", role="ok")
        await go.ok("give", "root", user="ann", role="ok")
        assert await go("of", "root", user="ann") == ["ok"]


async def test_a_tenant_keeps_an_admin(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.access.first_admin(go.tenant, "ann", Root)
        with pytest.raises(Conflict):
            await go.access.first_admin(go.tenant, "bob", Root)
        await go.until("write", "ann", "write")
        assert await go("take", "ann", user="ann", role="root") == 409
        await go.ok("give", "ann", user="bob", role="root")
        await go.until("write", "bob", "write")
        # Both take the role from the other at the same moment. One must stay.
        found = await asyncio.gather(go("take", "ann", user="bob", role="root"), go("take", "bob", user="ann", role="root"))
        left = await go("of", "root", user="ann") + await go("of", "root", user="bob")
        assert left == ["root"], found
        assert sorted(isinstance(status, int) for status in found) == [False, True], found


async def test_a_fresh_permission_does_not_wait_for_the_refresh(target, monkeypatch):
    async with world(target, monkeypatch, refresh=300) as go:
        await go.ok("give", "root", user="ann", role="root")
        await go.until("purge", "ann", "purge")
        # Another worker takes the role: this one does not hear about it.
        async with target.open() as db:
            token = batch._request.set(batch._Request("test", Caller(go.tenant), False, set()))
            try:
                await db.delete(await db.first(Select(AccessMember).where(AccessMember.user_id == "ann")))
            finally:
                batch._request.reset(token)
        assert await go("read", "ann") == "read"  # until the next refresh
        assert await go("purge", "ann") == 403
        assert await go("give", "ann", user="bob", role="reader") == 403


async def test_a_change_of_another_worker_arrives(target, monkeypatch):
    if target.kind == "sqlite":
        pytest.skip("a SQLite app has one worker")
    async with world(target, monkeypatch) as go:
        other = World(target, FAST)
        other.tenant = go.tenant
        async with TestApp(other.app):
            await other.access.first_admin(go.tenant, "ann", Root)
            await go.until("write", "ann", "write")


async def test_every_change_is_in_the_log(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.ok("add_role", "root", {"name": "helper", "permissions": ["docs:write", "docs:read"]})
        await go.ok("give", "root", user="ann", role="helper")
        assert await go("give", "ann", user="ann", role="root") == 403
        await go.ok("remove_role", "root", name="helper")
        db = go.access._stored._db
        token = batch._request.set(batch._Request("test", Caller(go.tenant), False, set()))
        try:
            rows = await db.all(Select(AccessEntry).order(AccessEntry.id.asc()))
        finally:
            batch._request.reset(token)
        assert [(row.actor, row.action, row.role, row.detail) for row in rows] == [
            ("root", "add role", "helper", "docs:read docs:write"),
            ("root", "give", "helper", "ann"),
            ("root", "remove role", "helper", "docs:read docs:write"),
        ]


async def test_a_permission_that_the_code_lost_allows_nothing(target, monkeypatch, caplog):
    async with world(target, monkeypatch) as go:
        await go.ok("add_role", "root", {"name": "helper", "permissions": ["docs:read"]})
        await go.ok("give", "root", user="ann", role="helper")
        await go.until("read", "ann", "read")
        db = go.access._stored._db
        token = batch._request.set(batch._Request("test", Caller(go.tenant), False, set()))
        try:
            role = await db.first(Select(AccessRole))
            await db.add(AccessGrant(role_id=role.id, permission="old:thing"))
        finally:
            batch._request.reset(token)
        await go.ok("give", "root", user="bob", role="helper")
        await go.until("read", "bob", "read")
        assert "'old:thing', which this app does not know" in caplog.text


async def test_without_the_database_nobody_gets_in(target, monkeypatch, caplog):
    async with world(target, monkeypatch) as go:
        await go.ok("give", "root", user="ann", role="reader")
        await go.until("read", "ann", "read")
        stored = go.access._stored
        find = type(stored._db).find

        async def down(self, *args, **options):
            raise DatabaseDown("the database cannot be reached, try again")

        monkeypatch.setattr(type(stored._db), "find", down)
        await go.until("read", "ann", 503)
        assert await go("read", "root") == 503  # also a role from the token: nobody can say what was taken away
        monkeypatch.setattr(type(stored._db), "find", find)
        await go.until("read", "ann", "read")
        assert caplog.text.count("the stored roles cannot be read") == 1


async def test_missing_tables_stop_the_app(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    app = App(Docs, config={"database": {"name": "none.db", "kind": "sqlite"}}, tokens={"a": Caller("t", "a")},
              provide=[Access(roles=[Root], stored=StoredRoles())])
    with pytest.raises(DatabaseError) as error:
        async with TestApp(app):
            pass
    assert "vector db migrate" in "".join(error.value.__notes__)


def test_fixed_roles_cannot_be_changed_and_replicas_cannot_be_fresh():
    @unit
    class Lagging:
        @query(path="/", allow=DocCan.PURGE, replica=True)
        async def go(self) -> int:
            return 1

    @unit
    class Fast:
        page = query(AccessNote, path="/", allow=DocCan.PURGE).newest().page(5)

    database = {"database": {"name": "x", "user": "x"}}
    for cls, text in ((Lagging, "a replica can be behind"), (Fast, "cannot ask the database about 'docs:purge'")):
        with pytest.raises(StartupError, match=text):
            App(cls, tokens={"a": Caller("t", "a")}, config=database,
                provide=[Access(roles=[Root], stored=StoredRoles())])
    with pytest.raises(StartupError, match="These roles are fixed in the code"):
        asyncio.run(Access(roles=[Root]).give("ann", Root))


class AccessNote(Model, table="access_notes", tenant=True):
    id: int = key()
    tenant_id: str


async def test_migrations_know_the_tables(tmp_path, monkeypatch):
    from vector2.data.migrate.catalog import discover

    monkeypatch.undo()  # conftest hides them from the other tests
    assert {AccessChange, AccessRole, AccessGrant, AccessMember, AccessEntry} <= set(discover(tmp_path))
