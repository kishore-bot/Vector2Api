"""`db.page`: rows, the next cursor and the total, on every database."""

import base64
import json
from datetime import datetime
from decimal import Decimal

import pytest
from test_one_orm import target, tenant_name, tenant_of  # noqa: F401 (the fixture)
from vector2 import Access, App, Caller, Can, Db, Deleted, Invalid, Model, Role, Select, key, now, provider, query, rule, unit

from data_common import app_on, tables
from vector2.data.paging import Page
from vector2.data.repo import Repo


class Item(Model, table="data_items", tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    price: Decimal
    rank: int
    note: str | None = None
    made: datetime = now()
    gone: Deleted = None


def item(owner="ann", price="1", rank=1) -> Item:
    return Item(owner=owner, price=Decimal(price), rank=rank)


async def filled(db: Db) -> list[int]:
    found = []
    for price, rank in [("2.5", 1), ("10", 2), ("0.5", 1), ("2.50", 3), ("7", 2)]:
        found.append((await db.add(item(price=price, rank=rank))).id)
    found.append((await db.add(item("bob", "3", 2))).id)
    return found


async def walk(db: Db, select, size: int) -> list[Item]:
    seen, after = [], None
    while True:
        page = await db.page(select, size=size, after=after)
        seen += page.items
        after = page.next
        if after is None:
            return seen
        assert len(page.items) == size


async def test_the_pages_are_all_rows_once_in_order(target) -> None:
    async with tables(target, Item) as db:
        with tenant_of(tenant_name()):
            await db.add(item(price="100"))
        with tenant_of(tenant_name()):
            await filled(db)
            gone = await db.add(item(price="4"))
            await db.delete(gone)
            for select in [
                Select(Item),
                Select(Item).order(Item.price),
                Select(Item).order(Item.price.desc()),
                Select(Item).order(Item.rank, Item.price.desc()),
                Select(Item).newest(),
                Select(Item).order(Item.made, Item.owner.desc()),
                Select(Item).where(Item.rank == 2).order(Item.price),
            ]:
                whole = [row.id for row in await db.all(select)]
                for size in (1, 2, 4):
                    assert [row.id for row in await walk(db, select, size)] == whole, (select.sorts, size)
                page = await db.page(select, size=2)
                assert page.total == len(whole)
            assert await db.page(Select(Item).where(Item.rank == 99)) == Page([], None, 0)


async def test_a_new_row_does_not_shift_the_next_page(target) -> None:
    async with tables(target, Item) as db:
        with tenant_of(tenant_name()):
            await filled(db)
            first = await db.page(Select(Item).oldest(), size=3)
            added = await db.add(item(price="1"))
            rest = await db.page(Select(Item).oldest(), size=10, after=first.next)
            assert rest.items[-1].id == added.id and len(rest.items) == 4 and rest.total == 7


def forged(parts) -> str:
    return base64.urlsafe_b64encode(json.dumps(parts).encode()).decode()


async def test_a_bad_cursor_or_size_is_refused(tmp_path) -> None:
    from test_one_orm import DatabaseSettings, Target

    target = Target("sqlite", DatabaseSettings(name="p.db", kind="sqlite"), tmp_path, str(tmp_path))
    async with tables(target, Item) as db:
        with tenant_of("acme"):
            await filled(db)
            by_price = Select(Item).order(Item.price)
            good = (await db.page(by_price, size=1)).next
            for after in [
                "???", "", "x" * 5000, forged({}), forged([1]), forged([["price", False, "1"]]),
                forged([["price", False, "NaN"], ["id", False, 1]]),
                forged([["price", False, "1"], ["id", False, "1 OR 1=1"]]),
                forged([["price", False, "1"], ["id", False, 2**70]]),
                forged([["price", True, "1"], ["id", True, 1]]),
                forged([["id", False, 1]]),
            ]:
                with pytest.raises(Invalid):
                    await db.page(by_price, size=1, after=after)
            with pytest.raises(Invalid):
                await db.page(Select(Item).order(Item.rank), size=1, after=good)
            for size in (0, -1, 1001, True, 2.5):
                with pytest.raises(Invalid):
                    await db.page(by_price, size=size)
            with pytest.raises(TypeError, match="None"):
                await db.page(Select(Item).order(Item.note))
            with pytest.raises(TypeError, match="limit"):
                await db.page(Select(Item).limit(3))
            found = await Repo_of(db).find(owner="ann").newest().paged(size=2)
            assert found.total == 5 and len(found.items) == 2 and found.next


def Repo_of(db: Db):
    repo = Repo[Item]()
    repo.db = db
    return repo


class ItemCan(Can):
    MINE = "items:mine"


class Holder(Role):
    can = ItemCan.MINE


@rule(ItemCan.MINE)
class OwnItems:
    def only(self, user: Caller):
        return Item.owner == user.user_id


@provider
def access() -> Access:
    return Access(roles=[Holder], rules=[OwnItems])


@unit
class Items:
    db: Db

    @query(allow=ItemCan.MINE)
    async def list(self, after: str | None = None) -> Page[Item]:
        return await self.db.page(Select(Item).oldest(), size=2, after=after)


async def test_a_route_returns_a_typed_page_of_the_callers_rows_only(target) -> None:
    tenant = tenant_name()
    async with tables(target, Item) as db:
        with tenant_of(tenant):
            await filled(db)
    tokens = {name: Caller(tenant, name, ("holder",)) for name in ("ann", "bob")}
    async with app_on(target, App(Items, tokens=tokens)) as api:
        first = (await api.call("Items.list", token="ann")).json
        assert first["total"] == 5 and len(first["items"]) == 2
        second = (await api.call("Items.list", data={"after": first["next"]}, token="ann")).json
        assert {row["owner"] for row in second["items"]} == {"ann"} and second["total"] == 5
        bob = (await api.call("Items.list", token="bob")).json
        assert (bob["total"], len(bob["items"]), bob["next"]) == (1, 1, None)
        # A cursor of one caller gives the other nothing that is not theirs.
        stolen = (await api.call("Items.list", data={"after": first["next"]}, token="bob")).json
        assert {row["owner"] for row in stolen["items"]} <= {"bob"}
