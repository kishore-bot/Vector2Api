"""A new row and the check of its tenant references are one statement. It must hold as much as separate checks."""

import asyncio
from typing import Annotated

import pytest

from test_batch import statements
from test_one_orm import tenant_of
from vector2 import Conflict, Db, Model, NotFound, Ref, key, unscoped
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError
from vector2.data.db import open_db


class CheckedShop(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class CheckedBuyer(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class CheckedSale(Model, tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    shop_id: Annotated[int, Ref(CheckedShop)]
    buyer_id: Annotated[int, Ref(CheckedBuyer)] | None
    number: str
    tags: list[str]
    before: Annotated[int, Ref("CheckedSale")] | None = None


class CheckedPlain(Model):
    number: str = key()


def sale(shop: int, buyer: int | None = None, number: str = "1", **more) -> CheckedSale:
    return CheckedSale(shop_id=shop, buyer_id=buyer, number=number, tags=["a", 'b"'], **more)


async def ready(db: Db) -> None:
    with unscoped():
        await db.create_tables(CheckedShop, CheckedBuyer, CheckedSale)
        for tenant in ("blue", "green"):
            await db.add(CheckedShop(tenant_id=tenant, name=tenant))
            await db.add(CheckedBuyer(tenant_id=tenant, name=tenant))


async def test_one_statement_and_the_same_errors(database, statements) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        with tenant_of("blue"):
            async with db.transaction():
                statements.clear()
                made = await db.add(sale(1, 1))
                assert len(statements) == 1 and "FOR SHARE" in statements[0]
                assert (made.tenant_id, made.shop_id, made.buyer_id, made.tags) == ("blue", 1, 1, ["a", 'b"'])
                # The missing one is named, and the transaction goes on.
                with pytest.raises(NotFound, match="no such CheckedShop"):
                    await db.add(sale(2, 2, "2"))
                with pytest.raises(NotFound, match="no such CheckedBuyer"):
                    await db.add(sale(1, 2, "2"))
                assert (await db.add(sale(1, None, "3", before=made.id))).before == made.id
            with pytest.raises(NotFound, match="no such CheckedSale"):
                await db.add(sale(1, number="4", before=999))
            itself = await db.add(sale(1, number="5", id=500, before=500))
            assert itself.before == itself.id == 500
            with pytest.raises(Conflict, match="number is already taken"):
                await db.add(sale(1, number="1"))
        with tenant_of("green"):
            with pytest.raises(NotFound):
                await db.add(sale(2, number="6", before=500))
            assert await db.count(CheckedSale) == 0


async def test_columns_of_other_types(database) -> None:
    """A table made by hand may use its own types, such as an enum."""
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        for change in ("CREATE TYPE sale_number AS ENUM ('1', '2')",
                       "ALTER TABLE checked_sales ALTER number TYPE sale_number USING number::sale_number",
                       "ALTER TABLE checked_sales ALTER buyer_id TYPE integer",
                       "ALTER TABLE checked_sales ALTER tags TYPE json"):
            await db._run(change, [])
        with tenant_of("blue"):
            made = await db.add(sale(1, 1, "2"))
            assert (made.number, made.buyer_id, made.tags) == ("2", 1, ["a", 'b"'])


async def test_the_reference_is_held(database) -> None:
    """Nobody can take the shop away while the sale is not committed yet."""
    settings = Config({"database": database}).database
    async with open_db(settings) as db, open_db(settings) as other:
        await ready(db)
        stop = asyncio.Event()
        stored = asyncio.Event()

        async def sell() -> None:
            with tenant_of("blue"):
                async with db.transaction():
                    await db.add(sale(1))
                    stored.set()
                    await stop.wait()

        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(sell())
            await asyncio.wait_for(stored.wait(), 5)
            for change in ("SELECT 1 FROM checked_shops WHERE id = 1 FOR UPDATE SKIP LOCKED",
                           "SELECT 1 FROM checked_shops WHERE id = 1 FOR NO KEY UPDATE SKIP LOCKED"):
                assert await other._run(change, []) == ([], 0)
            stop.set()


@pytest.mark.parametrize(("change", "kept", "error"), [
    ("UPDATE checked_shops SET tenant_id = 'green' WHERE id = 1", True, NotFound),
    ("DELETE FROM checked_shops WHERE id = 1", True, NotFound),
    ("UPDATE checked_shops SET name = 'new' WHERE id = 1", True, None),
    ("DELETE FROM checked_shops WHERE id = 1", False, None),
])
async def test_a_reference_that_changes_meanwhile(database, change, kept, error) -> None:
    """The insert waits for the other transaction and sees what it left."""
    settings = Config({"database": database}).database
    async with open_db(settings) as db, open_db(settings) as other:
        await ready(db)

        async def sell() -> CheckedSale:
            with tenant_of("blue"):
                return await db.add(sale(1))

        class Undo(Exception):
            pass

        try:
            async with asyncio.TaskGroup() as tasks:
                locked, go = asyncio.Event(), asyncio.Event()

                async def hold() -> None:
                    async with other.transaction():
                        await other._run(change, [])
                        locked.set()
                        await go.wait()
                        if not kept:
                            raise Undo

                async def held() -> None:
                    try:
                        await hold()
                    except Undo:
                        pass

                tasks.create_task(held())
                await asyncio.wait_for(locked.wait(), 5)
                selling = tasks.create_task(asyncio.wait_for(sell(), 5))
                await asyncio.sleep(0.2)
                assert not selling.done(), "it waits for the lock"
                go.set()
        except* NotFound:
            assert error is NotFound
        else:
            assert error is None and selling.result().shop_id == 1
        with tenant_of("blue"):
            assert await db.count(CheckedSale) == (0 if error else 1)


async def test_a_duplicate_ends_the_transaction_as_for_every_row(database) -> None:
    """With and without references. A nested transaction keeps the outer one alive."""
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        await db.create_tables(CheckedPlain)
        with tenant_of("blue"):
            for make in (lambda: CheckedPlain(number="1"), lambda: sale(1, number="1")):
                await db.add(make())
                with pytest.raises(DatabaseError, match="an earlier statement"):
                    async with db.transaction():
                        with pytest.raises(Conflict):
                            await db.add(make())
                        await db.count(CheckedPlain)
                async with db.transaction():
                    with pytest.raises(Conflict):
                        async with db.transaction():
                            await db.add(make())
                    await db.add(CheckedPlain(number=type(make()).__name__))
            assert await db.count(CheckedPlain) == 3 and await db.count(CheckedSale) == 1
