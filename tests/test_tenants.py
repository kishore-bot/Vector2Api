"""Enforce tenant and permission boundaries over HTTP/3 with PostgreSQL."""

import asyncio
import json
import logging
from typing import Annotated
from urllib.parse import urlencode

import pytest

from conftest import Reply
from test_auth import auth_material, provider
from test_batch import statements
from vector2 import App, Caller, Db, Forbidden, Limits, Model, Ref, command, key, query, unit, unscoped
from vector2.config.settings import Config
from vector2.data.db import open_db


READ = "orders:read"
WRITE = "orders:write"
BLUE = [(1, 10), (3, 30)]
GREEN = [(2, 20), (4, 40)]


class TenantCustomer(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class TenantOrder(Model, tenant=True, table="tenant_orders"):
    id: int = key()
    tenant_id: str
    customer: Annotated[int, Ref(TenantCustomer)]
    amount: int


class ReplicaOrder(Model, tenant=True, table="replica_orders"):
    id: int = key()
    tenant_id: str
    standby: bool


@unit(path="/")
class Orders:
    db: Db

    page = query(TenantOrder, allow=READ).filter(TenantOrder.id).order(TenantOrder.id).page(1)

    @query(allow=READ)
    async def read(self, n: int) -> TenantOrder:
        return await self.db.get(TenantOrder, n)

    @query(allow=READ)
    async def fresh(self, n: int) -> TenantOrder:
        return await self.db.get(TenantOrder, n, fresh=True)

    @query(allow=READ)
    async def listed(self) -> list[TenantOrder]:
        return await self.db.all(query(TenantOrder).order(TenantOrder.id))

    @query(allow=READ)
    async def count(self, n: int) -> list[int]:
        first = await self.db.first(query(TenantOrder).where(TenantOrder.id >= n).order(TenantOrder.id))
        return [await self.db.count(TenantOrder), first.id if first else 0]

    @query(allow=READ)
    async def locked(self, n: int) -> list[int]:
        async with self.db.transaction():
            await self.db.get(TenantOrder, n, lock=True)
            rows = await self.db.all(query(TenantOrder).order(TenantOrder.id).lock())
            return [row.id for row in rows]

    @query(allow=READ)
    async def batch(self) -> list[int]:
        rows = await asyncio.gather(*(self.db.find(TenantOrder, n) for n in range(1, 5)))
        return [row.amount if row is not None else 0 for row in rows]

    @query(allow=READ)
    async def references(self) -> list[str]:
        rows = await self.db.all(query(TenantOrder).order(TenantOrder.id))
        return [(await self.db.get(TenantCustomer, row.customer)).name for row in rows]

    @query(allow=READ)
    async def cached(self) -> list[int]:
        rows = await self.db.all(query(TenantOrder).order(TenantOrder.id), cache="30s")
        return [row.amount for row in rows]

    @query(allow=READ)
    async def permissions(self, caller: Caller) -> list[str]:
        return list(caller.permissions)

    @query(public=True)
    async def anonymous(self) -> int:
        return await self.db.count(TenantOrder)

    @command(allow=WRITE)
    async def create(self, n: int, customer: int, tenant: str = "") -> TenantOrder:
        values = {"tenant_id": tenant} if tenant else {}
        return await self.db.add(TenantOrder(id=n, customer=customer, amount=100, **values))

    @command(allow=WRITE)
    async def edit(self, n: int, customer: int, tenant: str = "") -> TenantOrder:
        row = TenantOrder(id=n, customer=customer, amount=100)
        changes = {"tenant_id": tenant} if tenant else {"customer": customer, "amount": 200}
        return await self.db.update(row, **changes)

    @command(allow=WRITE)
    async def increment(self, n: int) -> TenantOrder:
        return await self.db.change(TenantOrder, n, TenantOrder.amount.increment(1))

    @command(allow=WRITE)
    async def remove(self, n: int) -> bool:
        await self.db.delete(TenantOrder(id=n, customer=1, amount=100))
        return True

    @query(allow=READ)
    async def mixed(self, caller: Caller, n: int) -> list[int]:
        if n % 3 == 0:
            return await self.batch()
        if n % 3 == 1:
            return await self.cached()
        row = await self.db.get(TenantOrder, 1 if caller.tenant == "blue" else 2)
        return [row.amount]


@unit(path="/")
class ReplicaReads:
    db: Db

    native = query(ReplicaOrder, allow=READ, replica=True).order(ReplicaOrder.id).page(2)

    @query(allow=READ, replica=True)
    async def python(self) -> list[ReplicaOrder]:
        return await self.db.all(query(ReplicaOrder).order(ReplicaOrder.id))


async def seed(database):
    async with open_db(Config({"database": database}).database) as db:
        with unscoped():
            await db.create_tables(TenantCustomer, TenantOrder)
            for tenant, rows in (("blue", BLUE), ("green", GREEN)):
                for n, amount in rows:
                    await db.add(TenantCustomer(id=n, tenant_id=tenant, name=f"{tenant}-{n}"))
                    await db.add(TenantOrder(id=n, tenant_id=tenant, customer=n, amount=amount))


async def call(tls, server, path, token=None, **command_args):
    # Read bearer headers from stdin so signed tokens stay out of the process list.
    headers = [f"Authorization: Bearer {token}"] if token else []
    options = ["-H", "@-"] if headers else []
    if command_args:
        path += "?" + urlencode(command_args)
        options += ["-X", "POST"]
    process = await asyncio.create_subprocess_exec(
        *tls.curl(server.port, path, *options, "-w", "\n%{http_code}"),
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
    )
    out, _ = await process.communicate("".join(f"{header}\n" for header in headers).encode())
    assert process.returncode == 0, path
    content, _, code = out.decode().rpartition("\n")
    return Reply(int(code), content)


def error(reply, status, code):
    assert (reply.status, reply.error) == (status, code)


async def test_scoped_crud_and_references(database, provider, tls):
    await seed(database)
    blue = provider.token(permissions=[READ, WRITE])
    green = provider.token(tenant="green", sub="bob", permissions=[READ, WRITE])
    app = App(Orders, config=provider.config() | {"database": database})
    async with app.serve(**tls.files) as server:
        async def get(path, token=blue):
            return await call(tls, server, path, token)

        for token, tenant, rows, foreign in ((blue, "blue", BLUE, 2), (green, "green", GREEN, 1)):
            result = (await get("/listed", token)).json
            assert [(r["id"], r["amount"], r["tenant_id"]) for r in result] == [
                (n, amount, tenant) for n, amount in rows
            ]
            for route in ("read", "fresh", "locked"):
                assert (await get(f"/{route}?n={rows[0][0]}", token)).status == 200
                error(await get(f"/{route}?n={foreign}", token), 404, "E_NOT_FOUND")
            assert (await get(f"/locked?n={rows[0][0]}", token)).json == [n for n, _ in rows]
            assert (await get(f"/count?n={foreign}", token)).json == [2, 3 if foreign == 2 else 2]
            assert (await get("/batch", token)).json == [
                dict(rows).get(n, 0) for n in range(1, 5)
            ]
            assert (await get("/references", token)).json == [f"{tenant}-{n}" for n, _ in rows]

        async def write(path, **body):
            return await call(tls, server, path, blue, **body)

        for tenant in ("green", "blue"):
            error(await write("/create", n=5, customer=1, tenant=tenant), 400, "E_VALIDATION")
            error(await write("/edit", n=1, customer=1, tenant=tenant), 400, "E_VALIDATION")
        error(await write("/create", n=5, customer=2), 404, "E_NOT_FOUND")
        error(await write("/edit", n=1, customer=2), 404, "E_NOT_FOUND")
        error(await write("/edit", n=2, customer=1), 404, "E_NOT_FOUND")
        error(await write("/increment", n=2), 404, "E_NOT_FOUND")
        error(await write("/remove", n=2), 404, "E_NOT_FOUND")
        made = await write("/create", n=5, customer=1)
        assert made.status == 200 and made.json == {
            "id": 5, "tenant_id": "blue", "customer": 1, "amount": 100,
        }
        error(await get("/read?n=5", green), 404, "E_NOT_FOUND")
        assert (await write("/edit", n=5, customer=3)).json["amount"] == 200
        assert (await write("/increment", n=5)).json["amount"] == 201
        assert (await write("/remove", n=5)).json is True
        error(await get("/read?n=5"), 404, "E_NOT_FOUND")
        assert (await get("/read?n=1")).json["amount"] == 10
        assert (await get("/read?n=2", green)).json["amount"] == 20
        error(await get("/anonymous"), 403, "E_FORBIDDEN")


async def test_unscoped_setup_and_read_are_audited(database, caplog):
    caplog.set_level(logging.INFO, logger="vector2.audit")
    await seed(database)
    async with open_db(Config({"database": database}).database) as db:
        with pytest.raises(Forbidden):
            await db.get(TenantOrder, 1)
        with pytest.raises(Forbidden):
            await db.add(TenantOrder(id=5, customer=1, amount=10))
        events = len(caplog.records)
        with unscoped():
            rows = await db.all(TenantOrder)
            assert {row.tenant_id for row in rows} == {"blue", "green"}
        assert any(record.name == "vector2.audit" and "unscoped" in record.message.lower()
                   for record in caplog.records[events:])
        with pytest.raises(Forbidden):
            await db.get(TenantOrder, 1)


async def test_permission_claim_and_native_pages(database, provider, tls):
    await seed(database)
    for claim in ("permissions", "https://orders.example.test/scope"):
        options = {} if claim == "permissions" else {"permissions_claim": claim}
        app = App(Orders, config=provider.config(**options) | {"database": database})
        async with app.serve(**tls.files) as server:
            for permission in (None, [WRITE], [READ + ":extra"]):
                token = provider.token(**({claim: permission} if permission else {}))
                error(await call(tls, server, "/page?limit=0", token), 403, "E_FORBIDDEN")
                error(await call(tls, server, "/read?n=bad", token), 403, "E_FORBIDDEN")
            if options:
                error(await call(tls, server, "/page", provider.token(permissions=[READ])),
                      403, "E_FORBIDDEN")
            error(await call(tls, server, "/page"), 401, "E_UNAUTHORIZED")
            for malformed in (None, True, [READ, 1]):
                token = provider.token(**{claim: malformed})
                error(await call(tls, server, "/page", token), 401, "E_UNAUTHORIZED")

            for tenant, rows, permissions in (
                ("blue", BLUE, [READ, "orders:audit"]),
                ("green", GREEN, f"{READ} orders:audit"),
            ):
                token = provider.token(tenant=tenant, **{claim: permissions})
                result = await call(tls, server, "/permissions", token)
                assert result.status == 200 and set(result.json) == {READ, "orders:audit"}
                error(await call(tls, server, "/create", token, n=5, customer=1),
                      403, "E_FORBIDDEN")
                first = await call(tls, server, "/page", token)
                assert first.status == 200
                cursor = first.json["next_cursor"]
                assert cursor
                second = await call(tls, server, f"/page?cursor={cursor}", token)
                assert second.status == 200 and second.json["next_cursor"] is None
                assert [(row["id"], row["amount"], row["tenant_id"])
                        for row in first.json["rows"] + second.json["rows"]] == [
                    (n, amount, tenant) for n, amount in rows
                ]
                other = 2 if tenant == "blue" else 1
                assert (await call(tls, server, f"/page?id={other}", token)).json["rows"] == []


async def test_cache_is_tenant_scoped(database, provider, tls, statements):
    await seed(database)
    settings = database | {"cache_entries": 30}
    app = App(Orders, config=provider.config() | {"database": settings})
    blue = provider.token(permissions=[READ, WRITE])
    green = provider.token(tenant="green", permissions=[READ])
    async with app.serve(**tls.files) as server:
        statements.clear()
        for token, amounts in ((blue, [10, 30]), (green, [20, 40])) * 2:
            result = await call(tls, server, "/cached", token)
            assert result.status == 200 and result.json == amounts
        assert len(statements) == 2
        assert (await call(tls, server, "/increment", blue, n=1)).json["amount"] == 11
        assert (await call(tls, server, "/cached", blue)).json == [11, 30]
        assert (await call(tls, server, "/cached", green)).json == [20, 40]


async def test_replica_reads_are_tenant_scoped(replica, provider, tls):
    await seed(replica.primary)
    async with open_db(Config({"database": replica.primary}).database) as db:
        await db._run(
            "CREATE VIEW replica_orders AS "
            "SELECT id, tenant_id, pg_is_in_recovery() AS standby FROM tenant_orders",
            [],
        )
    await replica.sync()
    settings = replica.primary | {"replicas": [replica.standby]}
    app = App(ReplicaReads, config=provider.config() | {"database": settings})
    async with app.serve(**tls.files) as server:
        for tenant, rows in (("blue", BLUE), ("green", GREEN)):
            token = provider.token(tenant=tenant, permissions=[READ])
            expected = [{"id": n, "tenant_id": tenant, "standby": True} for n, _ in rows]
            for path in ("/python", "/native"):
                async with asyncio.timeout(10):
                    while True:
                        result = await call(tls, server, path, token)
                        assert result.status == 200
                        actual = result.json if path == "/python" else result.json["rows"]
                        assert [row["id"] for row in actual] == [n for n, _ in rows]
                        if all(row["standby"] for row in actual):
                            assert actual == expected
                            break
                        await asyncio.sleep(0.05)


async def test_1000_mixed_http3_requests(database, provider, tls, tmp_path, monkeypatch):
    await seed(database)
    mixed = Orders.mixed
    arrived, release = asyncio.Event(), asyncio.Event()
    waiting = 0

    @query(path="/mixed", allow=READ)
    async def mixed_at_once(self, caller: Caller, n: int) -> list[int]:
        nonlocal waiting
        waiting += 1
        if waiting == 1000:
            arrived.set()
        await release.wait()
        return await mixed(self, caller, n)

    monkeypatch.setattr(Orders, "mixed", mixed_at_once)
    settings = database | {"wait": 10, "cache_entries": 30}
    app = App(Orders, config=provider.config() | {"database": settings},
              limits=Limits(max_inflight=2048, max_streams_per_connection=200))
    tokens = {tenant: provider.token(tenant=tenant, permissions=[READ]) for tenant in ("blue", "green")}
    async with app.serve(**tls.files) as server:
        async def transfers(group):
            tenant = "blue" if group % 2 == 0 else "green"
            rows = BLUE if tenant == "blue" else GREEN
            amounts = dict(rows)
            output = tmp_path / str(group)
            output.mkdir()
            process = await asyncio.create_subprocess_exec(
                *tls.curl(server.port, "/mixed?n=[1-100]", "-K", "-", "-Z", "--parallel-max", "100",
                          "-o", f"{output}/#1", "-w", "%{http_code}\n"),
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            )
            config = f'header = "Authorization: Bearer {tokens[tenant]}"\n'
            try:
                statuses, _ = await process.communicate(config.encode())
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
            assert process.returncode == 0
            assert statuses.splitlines() == [b"200"] * 100
            for n in range(1, 101):
                actual = json.loads((output / str(n)).read_text())
                if n % 3 == 0:
                    assert actual == [amounts.get(i, 0) for i in range(1, 5)]
                elif n % 3 == 1:
                    assert actual == list(amounts.values())
                else:
                    assert actual == [rows[0][1]]

        async with asyncio.TaskGroup() as group:
            for n in range(10):
                group.create_task(transfers(n))
            try:
                await asyncio.wait_for(arrived.wait(), timeout=12)
                assert server.stats().in_flight == 1000
            except TimeoutError:
                pytest.fail(f"{waiting} of 1000 concurrent requests reached the barrier")
            finally:
                release.set()
