"""Stored roles in a whole app. Needs the module `roles` (VECTOR2_TEST_ROLES set);
the tests that serve also need VECTOR2_TEST_ROLES_DB: the `[db]` lines of an empty
SQLite database whose tables are made (`vector2 migrate`). The rules themselves
are tested in Rust, in modules/identity/roles/src/tests."""

import asyncio
import os
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta

import pytest

if not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import App, Caller, command, query, unit  # noqa: E402
from vector2.errors import StartupError  # noqa: E402
from vector2.roles import SIGNED_IN, Access, AccessCan, Can, Role, StoredRoles  # noqa: E402

DB = os.environ.get("VECTOR2_TEST_ROLES_DB")
NEEDS_DB = pytest.mark.skipif(not DB, reason="VECTOR2_TEST_ROLES_DB is not set")
CONFIG = f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "roles"]\n[db]\n{DB}\n'
TOKENS = {
    # One tenant for each test would be cleaner; the database is empty at the start.
    "ann": Caller("acme", "ann"),
    "bob": Caller("acme", "bob"),
    "eve": Caller("beta", "eve"),
    # The user id of bob, in another tenant.
    "bee": Caller("beta", "bob"),
    "mia": Caller("beta", "mia", ["access:manage", "orders:read"]),
    "dee": Caller("delta", "dee", ["access:manage", "orders:read", "orders:refund"]),
}


class OrderCan(Can):
    READ = "orders:read"
    REFUND = Can("orders:refund", fresh=True)


class Admin(Role):
    can = AccessCan.MANAGE, OrderCan.READ, OrderCan.REFUND


@dataclass
class NewRole:
    name: str
    permissions: list[str]


@unit
class Orders:
    access: Access

    @query(path="/", allow=OrderCan.READ)
    def all(self) -> str:
        return "orders"

    @command(path="/refund", allow=OrderCan.REFUND)
    def refund(self) -> str:
        return "refunded"

    @command(path="/roles", allow=AccessCan.MANAGE)
    async def add(self, body: NewRole) -> None:
        await self.access.add_role(body.name, body.permissions)

    @command(path="/give/{user}/{role}", allow=AccessCan.MANAGE)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)

    @command(path="/lend/{user}/{role}/{millis}", allow=AccessCan.MANAGE)
    async def lend(self, user: str, role: str, millis: int) -> bool:
        until = datetime.now(UTC) + timedelta(milliseconds=millis)
        await self.access.give(user, role, until=until)
        return await self.access.ends(user, role) == until

    @command(path="/take/{user}/{role}", allow=AccessCan.MANAGE)
    async def take(self, user: str, role: str) -> None:
        await self.access.take(user, role)

    @command(path="/firsthere/{tenant}/{user}", allow=SIGNED_IN)
    async def first_here(self, tenant: str, user: str) -> None:
        await self.access.first_admin(tenant, user, Admin)

    @command(path="/first/{user}", public=True)
    async def first(self, user: str) -> None:
        await self.access.first_admin("acme", user, Admin)


def app(config: str = CONFIG, access: Access | None = None) -> App:
    given = access or Access(roles=[Admin], stored=StoredRoles(refresh=1))
    return App(Orders, provide=[given], tokens=TOKENS, config=config)


def bearer(token: str) -> dict:
    return {"authorization": f"Bearer {token}"}


NO_DB = '[server]\nhttp_tcp = true\n[modules]\nuse = ["roles"]\n'


def test_fresh_needs_stored_roles():
    with pytest.raises(StartupError, match="stored"):
        app(NO_DB, Access(roles=[Admin]))


@pytest.mark.parametrize("seconds", [0, 0.5, 301, True])
def test_refresh_has_limits(seconds):
    with pytest.raises(StartupError, match="refresh"):
        StoredRoles(refresh=seconds)


async def test_stored_roles_without_a_database_do_not_start(serving):
    with pytest.raises(Exception, match="database"):
        async with serving(app(NO_DB)):
            pass


@NEEDS_DB
async def test_a_role_that_is_given_counts_and_a_taken_one_does_not(serving):
    async with serving(app()) as (client, _):

        async def status(who: str, method: str, path: str, body: object = None) -> int:
            reply = await client.call(method, path, body, headers=bearer(who))
            return reply.status

        assert await status("ann", "GET", "/orders") == 403
        assert (await client.call("POST", "/orders/first/ann")).status == 200
        assert (await client.call("POST", "/orders/first/eve")).status == 409
        assert await status("ann", "POST", "/orders/refund") == 200
        assert await status("ann", "POST", "/orders/roles", {"name": "reader", "permissions": ["orders:read"]}) == 200
        assert await status("ann", "POST", "/orders/roles", {"name": "admin", "permissions": ["orders:read"]}) == 409
        assert await status("ann", "POST", "/orders/give/bob/reader") == 200
        assert await status("bob", "GET", "/orders") == 200
        # A role given in one tenant is no role of the same user id in another, also
        # when that tenant has a role of the same name.
        assert await status("mia", "POST", "/orders/roles", {"name": "reader", "permissions": ["orders:read"]}) == 200
        assert await status("bee", "GET", "/orders") == 403
        assert await status("eve", "GET", "/orders") == 403
        assert await status("bob", "POST", "/orders/give/eve/reader") == 403
        assert await status("ann", "POST", "/orders/take/bob/reader") == 200
        assert await status("bob", "GET", "/orders") == 403
        assert await status("ann", "POST", "/orders/take/ann/admin") == 409
        # A role for a time: it counts at once, and ends by itself before `refresh` is over.
        lent = await client.call("POST", "/orders/lend/bob/reader/600", headers=bearer("ann"))
        assert (lent.status, lent.json) == (200, True)
        assert await status("bob", "GET", "/orders") == 200
        await asyncio.sleep(0.8)
        assert await status("bob", "GET", "/orders") == 403
        assert await status("ann", "POST", "/orders/lend/bob/reader/-5") == 422
        assert await status("ann", "POST", "/orders/give/bob/reader") == 200
        assert await status("bob", "GET", "/orders") == 200


@NEEDS_DB
async def test_a_fixed_token_gives_itself_no_role_that_would_stay(serving):
    async with serving(app()) as (client, _):

        async def post(who: str, path: str) -> object:
            return await client.call("POST", path, headers=bearer(who))

        # Not for its own name, neither as the first admin ...
        refused = await post("dee", "/orders/firsthere/delta/dee")
        assert refused.status == 403 and b"real account" in refused.body, refused.body
        # ... but for another one.
        assert (await post("dee", "/orders/firsthere/delta/fay")).status == 200
        for path in ["/orders/give/dee/admin", "/orders/lend/dee/admin/60000"]:
            refused = await post("dee", path)
            assert refused.status == 403 and b"real account" in refused.body, (path, refused.body)
        assert (await post("dee", "/orders/give/gus/admin")).status == 200
