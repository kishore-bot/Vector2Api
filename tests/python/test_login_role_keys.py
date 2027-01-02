"""An API key may hold what a role gives its owner, and has it only as long as the owner
does. With roles of the code and with stored ones. Needs the modules `sqlite`, `login` and
`roles` installed and VECTOR2_TEST_ROLES set; otherwise it is skipped."""

import asyncio
import os

import pytest

if not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import Caller, command, query, unit  # noqa: E402
from vector2.roles import SIGNED_IN, Access, AccessCan, Can, Role, StoredRoles  # noqa: E402
from conftest import TCP, file_app, make_tables  # noqa: E402

PASSWORD = "correct horse battery"


class OrderCan(Can):
    READ = "orders:read"
    WRITE = "orders:write"
    AUDIT = "orders:audit"


class Member(Role):
    can = OrderCan.READ, OrderCan.WRITE


class Admin(Role):
    can = AccessCan.MANAGE, OrderCan.READ, OrderCan.WRITE


@unit
class Orders:
    @query(path="/read", allow=OrderCan.READ)
    async def read(self) -> str:
        return "read"

    @command(path="/write", allow=OrderCan.WRITE)
    async def write(self) -> str:
        return "written"

    @query(path="/audit", allow=OrderCan.AUDIT)
    async def audit(self) -> str:
        return "audit"


@unit
class Team:
    access: Access

    @command(path="/claim", allow=SIGNED_IN)
    async def claim(self, caller: Caller) -> None:
        await self.access.first_admin(caller.tenant, caller.user_id, Admin)

    @command(path="/give/{user}", allow=AccessCan.MANAGE)
    async def give(self, user: str) -> None:
        await self.access.give(user, Member)

    @command(path="/take/{user}", allow=AccessCan.MANAGE)
    async def take(self, user: str) -> None:
        await self.access.take(user, Member)


def config(folder, permissions: str) -> str:
    return (f'{TCP}[modules]\nuse = ["db", "sqlite", "login", "roles"]\n'
            f'[db]\nkind = "sqlite"\nname = "{(folder / "keys.db").as_posix()}"\n'
            f'[login]\nsign_up = true\napi_keys = true\ntenant = "acme"\npermissions = {permissions}\n')


class Person:
    def __init__(self, client, token):
        self.client, self.token = client, token

    async def call(self, method, path, body=None):
        return await self.client.call(method, path, body, self.client.bearer(self.token))

    async def may(self) -> tuple[int, int, int]:
        """The answers of reading, writing and the audit."""
        sent = [("GET", "/orders/read"), ("POST", "/orders/write"), ("GET", "/orders/audit")]
        return tuple([(await self.call(*one)).status for one in sent])

    async def key(self, *permissions):
        body = {"name": "script", "password": PASSWORD, "permissions": list(permissions)}
        return await self.call("POST", "/auth/keys", body)

    async def script(self, *permissions) -> "Person":
        made = await self.key(*permissions)
        assert made.status == 200, made.text
        assert made.json["info"]["permissions"] == sorted(permissions)
        return Person(self.client, made.json["key"])


async def sign_up(client, name) -> Person:
    reply = await client.call("POST", "/auth/sign-up", {"username": name, "password": PASSWORD})
    assert reply.status == 200, reply.text
    return Person(client, reply.json["access_token"])


async def test_a_key_holds_what_a_role_of_the_code_gives(serving, tmp_path):
    app = file_app(tmp_path, config(tmp_path, '["member"]'), Orders, provide=[Access(roles=[Member])])
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        assert await ann.may() == (200, 200, 403)
        script = await ann.script("orders:read")
        assert await script.may() == (200, 403, 403), "only what the key names"

        for name in ("orders:audit", "orders:read orders:write", "orders", ""):
            refused = await ann.key("orders:read", name)
            assert refused.status == 422 and "you do not have" in refused.text, (name, refused.text)

        # The name of a role is no way to everything that the role gives.
        assert await (await ann.script("member")).may() == (403, 403, 403)
        assert await (await ann.script()).may() == (403, 403, 403)
        # A key makes no key.
        assert (await script.key("orders:read")).status == 403


async def test_a_key_loses_what_a_stored_role_gave(serving, tmp_path):
    access = Access(roles=[Member, Admin], stored=StoredRoles(refresh=1))
    app = file_app(tmp_path, config(tmp_path, "[]"), Orders, Team, provide=[access])
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        boss, bob = await sign_up(client, "boss"), await sign_up(client, "bob")
        assert (await boss.call("POST", "/team/claim")).status == 200
        me = (await bob.call("GET", "/auth/me")).json["id"]
        assert (await bob.key("orders:read")).status == 422, "before he has the role"

        assert (await boss.call("POST", f"/team/give/{me}")).status == 200
        script = await bob.script("orders:read")
        assert await script.may() == (200, 403, 403)

        assert (await boss.call("POST", f"/team/take/{me}")).status == 200
        async with asyncio.timeout(10):
            while await script.may() != (403, 403, 403):
                await asyncio.sleep(0.1)
        assert (await bob.key("orders:read")).status == 422
        # He gets the role again: the same key works again, still only for reading.
        assert (await boss.call("POST", f"/team/give/{me}")).status == 200
        assert await script.may() == (200, 403, 403)
