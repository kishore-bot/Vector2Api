"""Batch real PostgreSQL queries behind HTTP/3 handlers."""

import asyncio
import logging
from collections.abc import AsyncIterator
from typing import Annotated

import pytest

from vector2 import (
    App, Caller, Contended, DatabaseError, Db, Limits, Model, NotFound, Ref, command,
    key, query, scope, stream, unit,
)
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data import batch
from vector2.data.model import meta_of


class Customer(Model):
    id: int = key()
    amount: int


class Order(Model):
    id: int = key()
    customer: Annotated[int, Ref(Customer, on_delete="cascade")]


class MissingTable(Model):
    id: int = key()


async def seed(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Customer, Order)
        await db.sql(t"INSERT INTO customers (amount) SELECT n*3 FROM generate_series(1,1000) n")
        await db.sql(t"INSERT INTO orders (customer) SELECT generate_series(1,1000)")


@pytest.fixture
def statements(monkeypatch):
    """Observe statements at the engine boundary, including unbatched reads."""
    calls = []
    execute = Db._run

    async def count(self, sql, values, *args, **kwargs):
        calls.append(sql)
        return await execute(self, sql, values, *args, **kwargs)

    monkeypatch.setattr(Db, "_run", count)
    return calls


@unit(path="/")
class Orders:
    db: Db

    @query(public=True)
    async def sequential(self, n: int) -> list[int]:
        rows = await self.db.all(query(Order).order(Order.id).limit(n))
        return [(await self.db.get(Customer, row.customer)).amount for row in rows]

    @query(public=True)
    async def parallel(self) -> list[int]:
        async with scope() as s:
            reads = [s.start(self.db.get(Customer, n)) for n in range(1, 101)]
        return [read.value.amount for read in reads]

    @query(public=True)
    async def large(self) -> int:
        found = await asyncio.gather(*(self.db.find(Customer, n) for n in range(1, 1002)))
        return sum(row is not None for row in found)

    @stream(public=True)
    async def live(self) -> AsyncIterator[int]:
        for _ in range(2):
            yield (await self.db.get(Customer, 1)).amount

    @query(public=True)
    async def missing(self) -> bool:
        one, lost, other, absent = await asyncio.gather(
            self.db.get(Customer, 1), self.db.get(Customer, -1),
            self.db.find(Customer, 2), self.db.find(Customer, -2),
            return_exceptions=True,
        )
        return one.id == 1 and other.id == 2 and isinstance(lost, NotFound) and absent is None

    @query(public=True)
    async def failed(self) -> bool:
        errors = await asyncio.gather(
            *(self.db.get(MissingTable, n) for n in range(4)), return_exceptions=True
        )
        return all(isinstance(error, DatabaseError) and error.code == "42P01" for error in errors)

    @query(public=True)
    async def identity(self) -> bool:
        first = await self.db.get(Customer, 1)
        assert first is await self.db.find(Customer, 1)
        for wrong in (True, 1.0):
            try:
                row = await self.db.find(Customer, wrong)
            except (DatabaseError, TypeError, ValueError):
                continue
            assert row is not first
        return await self.db.get(Customer, 1, fresh=True) is not first

    @query(public=True)
    async def changes(self) -> bool:
        row = await self.db.get(Customer, 1)
        await self.db.update(row, amount=55)
        assert (await self.db.get(Customer, 1)).amount == 55
        await self.db.change(Customer, 1, Customer.amount.increment(1))
        assert (await self.db.get(Customer, 1)).amount == 56
        await self.db.sql(t"UPDATE customers SET amount=57 WHERE id=1")
        assert (await self.db.get(Customer, 1)).amount == 57
        assert (await self.db.get(Order, 1)).customer == 1
        await self.db.delete(row)
        assert await self.db.find(Order, 1) is None
        await self.db.add(Customer(id=1, amount=99))
        return (await self.db.get(Customer, 1)).amount == 99

    @query
    async def tenant(self, caller: Caller, n: int) -> str:
        customer = await self.db.get(Customer, int(caller.tenant) * 10 + n % 10 + 1)
        again = await self.db.get(Customer, customer.id)
        assert customer is again
        return f"{caller.tenant}/{again.amount}"


async def test_reference_loop_and_scope(database, tls, statements, caplog):
    await seed(database)
    app = App(Orders, config={"database": database}, tokens={"token": Caller("0")})
    caplog.set_level(logging.WARNING, logger="vector2")
    async with app.serve(**tls.files) as server:
        shapes = set()
        for n in (1, 100, 1000, 100):
            statements.clear()
            result = await tls.get(server.port, f"/sequential?n={n}")
            assert result.status == 200 and result.json == list(range(3, 3*n+1, 3))
            assert len(statements) == 2
            assert "=ANY($1)" in statements[-1].replace(" ", "").upper()
            shapes.add(statements[-1])
        assert len(shapes) == 1
        warnings = [r.message for r in caplog.records if "Customer" in r.message]
        assert len(warnings) == 1
        assert "sequential" in warnings[0] and "Order" in warnings[0]
        assert "scope()" in warnings[0] and "from Order to Customer" in warnings[0]
        assert not any(c.isdigit() for c in warnings[0].replace("N+1", ""))
        for path in ("parallel", "missing", "failed"):
            statements.clear()
            reply = await tls.get(server.port, "/" + path)
            assert reply.status == 200
            assert reply.json == (list(range(3, 301, 3)) if path == "parallel" else True)
            assert len(statements) == 1
        statements.clear()
        assert (await tls.get(server.port, "/large")).json == 1000
        assert len(statements) == 2 and set(statements) == shapes
        statements.clear()
        assert (await tls.get(server.port, "/live")).body == "3\n3\n"
        assert len(statements) == 2
        for path in ("identity", "changes"):
            reply = await tls.get(server.port, "/" + path)
            assert reply.status == 200 and reply.json is True


async def test_retry_locks_and_outside(database, tls, statements):
    await seed(database)
    seen = []

    @unit(path="/")
    class Retry:
        db: Db

        @command(public=True)
        async def retry(self) -> bool:
            assert batch.request().state is None
            assert not batch.state().rows
            row = await self.db.get(Customer, 1)
            if not seen:
                seen.append(row)
                raise Contended("retry this command")
            await self.db.get(Customer, 1, lock=True)
            await self.db.get(Customer, 1, lock=True)
            return row is not seen[0]

    async with open_db(Config({"database": database}).database) as db:
        assert await db.get(Customer, 1) is not await db.get(Customer, 1)
    async with App(Retry, config={"database": database}).serve(**tls.files) as server:
        statements.clear()
        client = await tls.start(server.port, "/retry", "-X", "POST")
        body, _ = await client.communicate()
        assert body == b"true"
        assert len(statements) == 4
        assert all("FOR UPDATE" in sql for sql in statements[-2:])


async def test_mixed_requests(database, tls, tmp_path, statements):
    await seed(database)
    tokens = {f"token-{n}": Caller(str(n)) for n in range(10)}
    app = App(Orders, tokens=tokens, config={"database": database | {"wait": 10}},
              limits=Limits(max_inflight=2048, max_streams_per_connection=200))
    async with app.serve(**tls.files) as server:
        statements.clear()

        async def many(tenant):
            out = tmp_path / str(tenant)
            out.mkdir()
            client = await tls.start(
                server.port, "/tenant?n=[1-100]", "-Z", "--parallel-max", "100",
                "-o", f"{out}/#1", token=f"token-{tenant}",
            )
            assert await client.wait() == 0
            for n in range(1, 101):
                assert (out / str(n)).read_text() == f'"{tenant}/{3*(tenant*10+n%10+1)}"'

        async with asyncio.TaskGroup() as tasks:
            for tenant in range(10):
                tasks.create_task(many(tenant))
        assert len(statements) == 1000


async def test_generation_and_savepoint(database, monkeypatch):
    await seed(database)
    async with open_db(Config({"database": database}).database) as db:
        execute = db._run
        loaded = asyncio.Event()
        resume = asyncio.Event()

        async def hold(sql, *args, **kwargs):
            answer = await execute(sql, *args, **kwargs)
            if "ANY(" in sql and not loaded.is_set():
                loaded.set()
                await resume.wait()
            return answer

        monkeypatch.setattr(db, "_run", hold)

        async def check():
            task = asyncio.create_task(db.get(Customer, 1))
            await asyncio.wait_for(loaded.wait(), 2)
            await db.sql(t"UPDATE customers SET amount=44 WHERE id=1")
            resume.set()
            assert (await task).amount == 3
            assert (await db.get(Customer, 1)).amount == 44
            async with db.transaction():
                before = await db.get(Customer, 1)
                with pytest.raises(ValueError):
                    async with db.transaction():
                        assert await db.get(Customer, 1) is not before
                        raise ValueError
                assert await db.get(Customer, 1) is not before

            row = await db.get(Customer, 1)
            with pytest.raises(ValueError):
                async with db.transaction():
                    raise ValueError
            assert await db.get(Customer, 1) is not row

        await batch.handler(check, "Orders.check", None, True, False)()


async def test_cancel_waiters(database):
    await seed(database)
    settings = Config({"database": database}).database
    async with open_db(settings) as db, open_db(settings) as blocker:
        async def active(expected):
            async with asyncio.timeout(2):
                while True:
                    rows, _ = await blocker._run(
                        "SELECT count(*) AS n FROM pg_stat_activity WHERE datname=current_database() "
                        "AND state='active' AND query LIKE 'SELECT %FROM %customers%ANY(%' "
                        "AND pid <> pg_backend_pid()", [], alone=True)
                    if rows[0]["n"] == expected:
                        return
                    await asyncio.sleep(.01)

        async def check():
            for last in (False, True):
                async with blocker.transaction():
                    await blocker._run("LOCK TABLE customers IN ACCESS EXCLUSIVE MODE", [])
                    async def read(n):
                        # The checks use the client outside the blocker's transaction.
                        return await db.get(Customer, n)
                    import contextvars
                    from vector2.data.tx import _current
                    ctx = contextvars.copy_context()
                    ctx.run(_current.set, None)
                    tasks = [asyncio.create_task(read(n), context=ctx.copy()) for n in ((3, 4) if last else (1, 2))]
                    await active(1)
                    tasks[0].cancel()
                    with pytest.raises(asyncio.CancelledError):
                        await tasks[0]
                    if last:
                        tasks[1].cancel()
                        with pytest.raises(asyncio.CancelledError):
                            await tasks[1]
                        await active(0)
                    else:
                        await active(1)
                if not last:
                    assert (await tasks[1]).id == 2

        await batch.handler(check, "Orders.cancel", None, True, False)()


def test_memory_bounds():
    state = batch._State(None)
    rows = [Order(id=i, customer=i) for i in range(5000)]
    state.remember(None, None, meta_of(Order), rows, 0)
    assert len(state.rows) == len(state.refs) == 4096
    assert sum(len(group) for group in {id(g): g for _, g in state.refs.values()}.values()) == 4096
