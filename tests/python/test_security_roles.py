"""Stored roles under attack, on SQLite and (with VECTOR2_TEST_DB) PostgreSQL: giving more
than one has, other tenants, two admins at once, the last admin, and rights that were taken
away. Needs the module `roles` installed and VECTOR2_TEST_ROLES set; else it is skipped."""

import asyncio
import os
from dataclasses import dataclass

import pytest

from conftest import TCP, own_database

if not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import App, Caller, _loop, command, query, unit  # noqa: E402
from vector2.roles import Access, AccessCan, Can, Role, StoredRoles  # noqa: E402


class OrderCan(Can):
    READ = "orders:read"
    REFUND = Can("orders:refund", fresh=True)


class Admin(Role):
    can = AccessCan.MANAGE, OrderCan.READ, OrderCan.REFUND


# Only stored roles count: the tokens say nothing, so nothing of theirs stays.
NAMES = ("ann", "bob", "cid", "eve")
TOKENS = {name: Caller("beta" if name == "eve" else "acme", name) for name in NAMES}


@dataclass
class NewRole:
    name: str
    permissions: list[str]


@unit
class Orders:
    access: Access

    @command(path="/first/{tenant}/{user}", public=True)
    async def first(self, tenant: str, user: str) -> None:
        await self.access.first_admin(tenant, user, Admin)

    @command(path="/refund", allow=OrderCan.REFUND)
    def refund(self) -> str:
        return "refunded"

    @command(path="/add", allow=AccessCan.MANAGE)
    async def add(self, body: NewRole) -> None:
        await self.access.add_role(body.name, body.permissions)

    @command(path="/change", allow=AccessCan.MANAGE)
    async def change(self, body: NewRole) -> None:
        await self.access.change_role(body.name, body.permissions)

    @command(path="/give/{user}/{role}", allow=AccessCan.MANAGE)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)

    @command(path="/take/{user}/{role}", allow=AccessCan.MANAGE)
    async def take(self, user: str, role: str) -> None:
        await self.access.take(user, role)

    @command(path="/forget/{user}", allow=AccessCan.MANAGE)
    async def forget(self, user: str) -> None:
        await self.access.forget_user(user)

    @query(path="/members/{role}", allow=AccessCan.MANAGE)
    async def members(self, role: str) -> list[str]:
        return await self.access.members(role)


class Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


@pytest.mark.parametrize("kind", ["sqlite", "postgres"])
async def test_nobody_gets_more_and_a_tenant_keeps_an_admin(kind, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    if kind == "sqlite":
        module, lines = "sqlite", f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/roles.db"\n'
    else:
        _, lines = own_database("v2_roles_attack_test")
        if lines is None:
            pytest.skip("VECTOR2_TEST_DB is not set")
        module, lines = "postgres", "[db]\n" + lines.removeprefix("[db]\n")
    config = f'{TCP}[modules]\nuse = ["db", "{module}", "roles"]\n{lines}\n'
    app = App(Orders, provide=[Access(roles=[Admin], stored=StoredRoles(refresh=1))], tokens=TOKENS, config=config)
    await _loop._command(app, Migrate(), str(tmp_path), "dev")
    async with serving(app) as (client, _):
        async def post(who, path, body=None):
            return (await client.call("POST", f"/orders/{path}", body, client.bearer(who))).status

        async def admins(who):
            reply = await client.call("GET", "/orders/members/admin", headers=client.bearer(who))
            return reply.json if reply.status == 200 else reply.status

        assert await post("ann", "first/acme/ann") == 200
        assert await post("eve", "first/beta/eve") == 200

        # Nobody gives, writes or takes more than they have.
        assert await post("ann", "add", {"name": "helper", "permissions": ["access:manage"]}) == 200
        assert await post("ann", "give/cid/helper") == 200
        assert await post("cid", "give/cid/admin") == 403
        assert await post("cid", "give/bob/admin") == 403
        assert await post("cid", "add", {"name": "more", "permissions": ["orders:refund"]}) == 403
        assert await post("cid", "change", {"name": "helper", "permissions": ["access:manage", "orders:refund"]}) == 403
        assert await post("cid", "take/ann/admin") == 403
        assert await post("cid", "forget/ann") == 403

        # Another tenant changes and reads only its own.
        assert await post("eve", "give/cid/admin") == 200
        assert await post("cid", "refund") == 403
        assert await post("eve", "take/ann/admin") == 404
        assert await post("eve", "forget/ann") == 200
        assert await admins("ann") == ["ann"]
        assert sorted(await admins("eve")) == ["cid", "eve"]

        # cid may also manage, so it would count as the admin that is left.
        assert await post("ann", "take/cid/helper") == 200

        # Two admins remove each other at the same moment, by both ways: one stays.
        for number in range(20):
            if await post("ann", "give/bob/admin") != 200:
                assert await post("bob", "give/ann/admin") == 200
            await asyncio.sleep(0.01)
            way = ("take/{}/admin", "forget/{}")[number % 2]
            done = await asyncio.gather(post("ann", way.format("bob")), post("bob", way.format("ann")))
            assert done.count(200) == 1, (number, done)
            left = [who for who in ("ann", "bob") if isinstance(await admins(who), list)]
            assert len(left) == 1 and await admins(left[0]) == left, (number, left)

        # The last admin stays, also against itself.
        last = left[0]
        assert await post(last, f"take/{last}/admin") == 409
        assert await post(last, f"forget/{last}") == 409

        # A right that is taken away is gone at once where it is asked fresh.
        other = "bob" if last == "ann" else "ann"
        assert await post(last, f"give/{other}/admin") == 200
        assert await post(other, "refund") == 200
        assert await post(last, f"take/{other}/admin") == 200
        assert await post(other, "refund") == 403
        assert await post(other, "give/cid/helper") == 403
