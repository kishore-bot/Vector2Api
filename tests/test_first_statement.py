"""A command starts its transaction together with its first read, in one round trip."""

import asyncio

import pytest

from vector2 import Db, Model, Select, key, unscoped
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError, DeadlineExceeded
from vector2.data import tenant
from vector2.data.db import PoolTimeout, open_db
from vector2.data.tx import Transaction, _current, transactional


class FirstRow(Model):
    id: int = key()
    n: int


OPEN = "SELECT count(*) AS n FROM pg_stat_activity WHERE datname = current_database() AND state LIKE 'idle in trans%'"


async def ready(db: Db) -> None:
    await db.create_tables(FirstRow)
    await db.add(FirstRow(n=1))


async def quiet(db: Db) -> None:
    """No transaction stays open."""
    async with asyncio.timeout(5):
        while (await db._run(OPEN, [], alone=True))[0][0]["n"]:
            await asyncio.sleep(0.01)


@pytest.fixture
def starts(monkeypatch) -> list[str]:
    found = []
    together, alone = Transaction.start_with, Transaction.enter

    def start_with(self, sql, *args):
        found.append("with " + " ".join(sql.split()[:2]))
        return together(self, sql, *args)

    async def enter(self, handle, db):
        if self._begun is None:
            found.append("alone")
        return await alone(self, handle, db)

    monkeypatch.setattr(Transaction, "start_with", start_with)
    monkeypatch.setattr(Transaction, "enter", enter)
    return found


async def test_only_a_read_of_the_orm_starts_it(database, starts, monkeypatch) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        async with db.transaction("repeatable read"):
            row = await db.get(FirstRow, 1, lock=True)
            rows, _ = await db._run("SELECT current_setting('transaction_isolation') AS level", [])
            assert rows[0]["level"] == "repeatable read"
            await db.update(row, n=2)
        assert starts == ['with SELECT "id",']
        async with db.transaction():
            await db.add(FirstRow(n=5))
        # SQL by hand can hide a write, so it waits for the start.
        async with db.transaction():
            with unscoped():
                await db.sql(t"SELECT * FROM {FirstRow}", FirstRow)
        async with db.transaction():
            async with db.transaction():
                assert await db.count(FirstRow) == 2
        assert starts == ['with SELECT "id",', "alone", "alone", "alone"]
        # With a tenant model in the app, the engine looks for its table first. That look is the start.
        monkeypatch.setattr(tenant, "_tables", {"a_table_that_is_not_here": "tenant"})
        async with db.transaction():
            await db.sql(t"SELECT * FROM {FirstRow}", FirstRow)
        assert starts[4:] == ["with SELECT EXISTS"]
        # Several tasks at once: one of them starts it, all see the same transaction.
        async with db.transaction():
            await db.add(FirstRow(n=6))
        async with db.transaction():
            async with asyncio.TaskGroup() as tasks:
                found = [tasks.create_task(db._run("SELECT pg_current_xact_id()::text AS x", [])) for _ in range(5)]
            assert len({task.result()[0][0]["x"] for task in found}) == 1
        await quiet(db)


async def test_a_first_statement_that_fails(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        for wrong, error in (("SELECT 1 / 0", DatabaseError), ("SELECT * FROM no_table", DatabaseError)):
            with pytest.raises(error):
                async with db.transaction():
                    await db._run(wrong, [])

        async def careless() -> int:
            try:
                await db.get(FirstRow, object())  # no value for a database
            except TypeError:
                pass
            return 1

        async def go(again) -> int:
            return await careless()

        with pytest.raises(DatabaseError, match="an earlier statement"):
            await transactional(go, "test", "read committed", None)(lambda: (None,))
        await quiet(db)
        assert (await db.get(FirstRow, 1)).n == 1


async def test_cancelled_while_it_starts(database) -> None:
    """The connection comes back, whatever the moment."""
    settings = Config({"database": database | {"pool": 2}}).database
    async with open_db(settings) as db, open_db(Config({"database": database}).database) as other:
        await ready(db)

        async def work() -> None:
            async with db.transaction():
                row = await db.get(FirstRow, 1, lock=True)
                await db.update(row, n=row.n + 1)

        for wait in (0, 0, 0.0005, 0.001, 0.002, 0.004) * 5:
            task = asyncio.create_task(work())
            await asyncio.sleep(wait)
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        async with other.transaction():
            await other.get(FirstRow, 1, lock=True)
            tasks = [asyncio.create_task(work(), context=_apart()) for _ in range(4)]
            await asyncio.sleep(0.2)
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
        before = (await db.get(FirstRow, 1)).n
        async with asyncio.timeout(5):
            await asyncio.gather(*(work() for _ in range(6)))
        assert (await db.get(FirstRow, 1)).n == before + 6
        await quiet(other)
        assert db.diagnostics()["pool"]["in_use"] == 0


def _apart():
    import contextvars

    context = contextvars.copy_context()
    context.run(_current.set, None)
    return context


async def test_no_connection_or_no_time(database) -> None:
    settings = Config({"database": database | {"pool": 1, "wait": 0.1, "statement_timeout": 0.3}}).database
    async with open_db(settings) as db, open_db(Config({"database": database}).database) as other:
        await ready(db)

        async def read() -> None:
            async with db.transaction():
                await db.all(Select(FirstRow).lock())

        async with other.transaction():
            await other.get(FirstRow, 1, lock=True)
            with pytest.raises(DeadlineExceeded):
                await asyncio.create_task(read(), context=_apart())
        async with db.transaction():
            await db.get(FirstRow, 1)
            with pytest.raises(PoolTimeout):
                await asyncio.create_task(read(), context=_apart())
        await read()
