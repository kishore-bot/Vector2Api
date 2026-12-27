"""The opt-in AuthZEN route through the engine's authentication and stored roles."""

import os
from uuid import uuid4

import pytest

DB = os.environ.get("VECTOR2_TEST_ROLES_DB")
if not os.environ.get("VECTOR2_TEST_ROLES") or not DB:
    pytest.skip("the roles integration database is not set", allow_module_level=True)

from vector2 import App, Caller, command, unit  # noqa: E402
from vector2.roles import Access, AccessCan, Can, Role, StoredRoles  # noqa: E402


class OrderCan(Can):
    READ = "orders:read"
    EVALUATE = "authzen:evaluate"


class Admin(Role):
    can = AccessCan.MANAGE, OrderCan.READ, OrderCan.EVALUATE


@unit(path="/authzen-test")
class Orders:
    access: Access

    @command(path="/first/{tenant}/{user}", public=True)
    async def first(self, tenant: str, user: str) -> None:
        await self.access.first_admin(tenant, user, Admin)


PATH = "/access/v1/evaluation"


def app(*, enabled: bool, tenant: str, other: str) -> App:
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "roles"]\n'
        f"[db]\n{DB}\n"
    )
    if enabled:
        config += '[roles]\nauthzen_resource = "orders"\n'
    tokens = {
        "reader": Caller(tenant, "machine", ("authzen:evaluate",)),
        "wrong-tenant": Caller(other, "machine", ("authzen:evaluate",)),
        "ordinary": Caller(tenant, "ordinary"),
    }
    return App(Orders, provide=[Access(roles=[Admin], stored=StoredRoles())], tokens=tokens, config=config)


def evaluation(subject: str) -> dict:
    return {
        "subject": {"type": "user", "id": subject},
        "resource": {"type": "application", "id": "orders"},
        "action": {"name": "orders:read"},
    }


async def test_authzen_does_not_add_a_route_by_default(serving):
    async with serving(app(enabled=False, tenant=uuid4().hex, other=uuid4().hex)) as (client, _):
        result = await client.call("POST", PATH, evaluation("subject"), headers=client.bearer("reader"))
        assert result.status == 404


async def test_authzen_evaluates_only_for_an_authorized_callers_tenant(serving):
    tenant, other = uuid4().hex, uuid4().hex
    async with serving(app(enabled=True, tenant=tenant, other=other)) as (client, _):
        assert (await client.call("POST", f"/authzen-test/first/{tenant}/subject")).status == 200
        assert (await client.call("POST", PATH, evaluation("subject"))).status == 401
        wrong = {"authorization": "Bearer nobody-has-this"}
        assert (await client.call("POST", PATH, evaluation("subject"), headers=wrong)).status == 401
        assert (await client.call("POST", PATH, evaluation("subject"), headers=client.bearer("ordinary"))).status == 403
        headers = {**client.bearer("reader"), "x-request-id": "fixture-1"}
        allowed = await client.call("POST", PATH, evaluation("subject"), headers=headers)
        assert allowed.status == 200 and allowed.json == {"decision": True}
        assert allowed.headers["x-request-id"] == "fixture-1"
        assert allowed.headers["cache-control"] == "no-store"
        unknown = await client.call("POST", PATH, evaluation("unknown"), headers=headers)
        assert unknown.status == 200 and unknown.json == {"decision": False}
        elsewhere = await client.call(
            "POST", PATH, evaluation("subject"), headers=client.bearer("wrong-tenant")
        )
        assert elsewhere.status == 200 and elsewhere.json == {"decision": False}
        forbidden = await client.call(
            "POST", PATH, {**evaluation("subject"), "context": {"tenant": other}}, headers=headers
        )
        assert forbidden.status == 200 and forbidden.json == {"decision": False}
        too_large = b"x" * 8193
        denied = await client.call("POST", PATH, too_large, headers=headers)
        assert denied.status == 413
