"""Rules that look at a row, with an injected part. Needs PostgreSQL: VECTOR2_TEST_DB
(address for psql) and VECTOR2_TEST_DB_CONFIG (the lines of `[db]`), and the
module `roles` with VECTOR2_TEST_ROLES set."""

import os
import subprocess

import pytest

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
if not ADDRESS or not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_DB or VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import App, Caller, command, query, service, unit  # noqa: E402
from vector2.db import Model, key  # noqa: E402
from vector2.roles import Access, Can, Role, rule  # noqa: E402


class RowCan(Can):
    READ = "rows:read"


class Reader(Role):
    can = RowCan.READ


class Order(Model, table="roles_order", tenant=True):
    id: int = key()
    tenant_id: str
    owner: str


@service
class Owners:
    def owns(self, user: Caller, order: Order) -> bool:
        return order.owner == user.user_id


@rule(RowCan.READ)
class OwnOrder:
    owners: Owners

    async def allow(self, user: Caller, order: Order) -> bool:
        return self.owners.owns(user, order)


@unit
class Rows:
    @query(path="/{order_id}", allow=RowCan.READ)
    async def one(self, order_id: int) -> int:
        return order_id

    @command(path="/{order_id}/close", allow=RowCan.READ)
    async def close(self, order_id: int) -> int:
        return order_id


async def test_a_rule_sees_the_row_of_the_callers_tenant(serving):
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-q", "-c", """
        drop table if exists roles_order;
        create table roles_order (id bigserial primary key, tenant_id text not null, owner text not null);
        insert into roles_order (tenant_id, owner) values ('acme', 'vi'), ('beta', 'vi'), ('acme', 'other');
    """], check=True)
    config = ('[server]\nhttp_tcp = true\n[modules]\nuse = ["roles", "postgres"]\n'
              f"[db]\n{os.environ['VECTOR2_TEST_DB_CONFIG']}\n")
    given = Access(roles=[Reader], rules=[OwnOrder])
    tokens = {"vi": Caller("acme", "vi", ("reader",))}
    headers = {"authorization": "Bearer vi"}
    async with serving(App(Rows, provide=[given], tokens=tokens, config=config)) as (client, _):
        for path, status in (("/rows/1", 200), ("/rows/2", 404), ("/rows/3", 403), ("/rows/9", 404)):
            reply = await client.call("GET", path, headers=headers)
            assert reply.status == status, (path, reply.body)
        assert (await client.call("POST", "/rows/1/close", headers=headers)).status == 200
        assert (await client.call("POST", "/rows/3/close", headers=headers)).status == 403
