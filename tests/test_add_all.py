"""`add_all` stores rows of one model together. The result must be that of single ones."""

import asyncio
import contextvars
from typing import Annotated
from uuid import UUID

import pytest

from test_batch import statements
from test_one_orm import tenant_of
from vector2 import Conflict, Db, Deleted, Invalid, Model, NotFound, Ref, key, unscoped
from vector2.config.settings import Config
from vector2.core.errors import DatabaseError
from vector2.data.db import open_db


class ManyShop(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class ManySale(Model, tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    shop_id: Annotated[int, Ref(ManyShop)]
    number: str
    tags: list[str]
    before: Annotated[int, Ref("ManySale")] | None = None


class ManyMark(Model):
    id: UUID = key()
    name: str


class ManyWord(Model):
    word: str = key()
    note: str | None = None


class ManyBox(Model, tenant=True):
    id: int = key()
    tenant_id: str
    deleted_at: Deleted = None


class ManyThing(Model, tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    box_id: Annotated[int, Ref(ManyBox)]
    shop_id: Annotated[int, Ref(ManyShop)] | None
    number: int


def thing(n: int, box: int = 1, shop: int | None = 1, **more) -> ManyThing:
    return ManyThing(box_id=box, shop_id=shop, number=n, **more)


async def ready(db: Db) -> None:
    with unscoped():
        await db.create_tables(ManyShop, ManySale, ManyMark, ManyWord, ManyBox, ManyThing)
        for tenant in ("blue", "green"):
            await db.add(ManyShop(tenant_id=tenant, name=tenant))
            await db.add(ManyBox(tenant_id=tenant))


async def test_many_rows_need_few_statements_and_keep_their_order(database, statements) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        with tenant_of("blue"):
            async with db.transaction():
                statements.clear()
                made = await db.add_all(thing(n, shop=1 if n % 3 else None) for n in range(300, 0, -1))
                # One check for both references, then 128, 128, 32, 8 and 4 rows.
                assert len(statements) == 6 and statements[0].count("FOR SHARE") == 2
            assert [row.number for row in made] == list(range(300, 0, -1))
            assert [row.id for row in made] == list(range(1, 301))
            assert {row.tenant_id for row in made} == {"blue"}
            assert all((row.shop_id is None) == (row.number % 3 == 0) for row in made)
            assert await db.counts_of(ManyThing.box_id, 1, ManyThing.number > 290) == [300, 10]
        # Keys that are known before are matched by key.
        marks = await db.add_all(ManyMark(name=f"m{n}") for n in range(5))
        assert [mark.name for mark in marks] == [f"m{n}" for n in range(5)]
        words = await db.add_all([ManyWord(word=w) for w in ("pear", "apple", "fig")])
        assert [word.word for word in words] == ["pear", "apple", "fig"]
        # An own number for some rows only, so each goes alone.
        with tenant_of("green"):
            some = await db.add_all([thing(901, 2, 2, id=5000), thing(902, 2, None)])
            assert some[0].id == 5000 and some[1].id != 5000
        assert await db.add_all([]) == []
        with pytest.raises(Invalid, match="up to 1000 rows"):
            await db.add_all(ManyWord(word=str(n)) for n in range(1001))


async def test_all_or_none_and_the_same_errors(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        with tenant_of("blue"):
            # The shop and the box of another tenant, and one that nobody has.
            for wrong, name in (((1, 2), "ManyShop"), ((2, 1), "ManyBox"), ((1, 77), "ManyShop")):
                with pytest.raises(NotFound, match=f"no such {name}"):
                    await db.add_all([thing(1), thing(2), thing(3, *wrong)])
            with pytest.raises(Conflict, match="number is already taken"):
                await db.add_all([thing(1), thing(2), thing(1)])
            with pytest.raises(Invalid, match="leave the tenant field empty"):
                await db.add_all([thing(1), thing(2, tenant_id="green")])
            assert await db.count(ManyThing) == 0
            async with db.transaction():
                # A missing reference is found before anything is stored, so the transaction goes on.
                with pytest.raises(NotFound):
                    await db.add_all([thing(1), thing(2, 2)])
                await db.add_all([thing(1), thing(2)])
            assert await db.count(ManyThing) == 2
            with pytest.raises((Conflict, DatabaseError)):
                async with db.transaction():
                    with pytest.raises(Conflict):
                        await db.add_all([thing(3), thing(2)])
                    await db.add(thing(4))
            assert await db.count(ManyThing) == 2
            # A row may point at one before it in the same list. These go one by one.
            first = ManySale(shop_id=1, number="a", tags=['x"'], id=70)
            sales = await db.add_all([first, ManySale(shop_id=1, number="b", tags=[], id=71, before=70)])
            assert [sale.before for sale in sales] == [None, 70] and sales[0].tags == ['x"']
        with tenant_of("green"):
            with pytest.raises(NotFound):
                await db.add_all([ManySale(shop_id=2, number=n, tags=[], before=70) for n in "cd"])
        with unscoped():
            with pytest.raises(NotFound):
                await db.add_all([thing(8, 1, 1, tenant_id="green"), thing(9, 1, 1, tenant_id="blue")])
            both = await db.add_all([thing(8, 2, 2, tenant_id="green"), thing(9, 1, 1, tenant_id="blue")])
            assert [row.tenant_id for row in both] == ["green", "blue"]


async def test_the_rows_it_points_at_are_held(database) -> None:
    """Nobody can move or lock the shop while the rows are not committed yet."""
    settings = Config({"database": database}).database
    async with open_db(settings) as db, open_db(settings) as other:
        await ready(db)

        async def free() -> list[int]:
            """How many of the two locks somebody else could take on the shop."""
            asks = [f"SELECT 1 FROM many_shops WHERE id = 1 FOR {mode} SKIP LOCKED" for mode in ("UPDATE", "NO KEY UPDATE")]
            return [len((await other._run(ask, []))[0]) for ask in asks]

        def elsewhere() -> asyncio.Task[list[int]]:  # outside the transaction of this test
            return asyncio.create_task(free(), context=contextvars.Context())

        with tenant_of("blue"):
            async with db.transaction():
                await db.add_all([thing(1), thing(2)])
                assert await elsewhere() == [0, 0]
            assert await elsewhere() == [1, 1]


async def test_counts_of_a_row_need_that_row(database, statements) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await ready(db)
        with tenant_of("blue"):
            await db.add_all(thing(n) for n in range(4))
            for _ in range(2):
                statements.clear()
                assert await db.counts_of(ManyThing.box_id, 1, ManyThing.number > 1, ManyThing.number == 0) == [4, 2, 1]
                assert len(statements) == 1
            empty = await db.add(ManyBox())
            assert await db.counts_of(ManyThing.box_id, empty.id, ManyThing.number > 1) == [0, 0]
            for wrong in (2, 999, None):
                with pytest.raises(NotFound, match="no such ManyBox"):
                    await db.counts_of(ManyThing.box_id, wrong, ManyThing.number > 1)
            await db.delete(empty)
            with pytest.raises(NotFound):
                await db.counts_of(ManyThing.box_id, empty.id, ManyThing.number > 1)
        with tenant_of("green"):
            with pytest.raises(NotFound):
                await db.counts_of(ManyThing.box_id, 1, ManyThing.number > 1)
            assert await db.counts_of(ManyThing.box_id, 2, ManyThing.number > 1) == [0, 0]
        with unscoped():
            assert await db.counts_of(ManyThing.box_id, 1, ManyThing.number > 1) == [4, 2]
