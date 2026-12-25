"""Sum, average, min, max and group by, on every database (`live` runs all five)."""

import uuid
from dataclasses import dataclass
from datetime import UTC, date, datetime
from decimal import Decimal
from typing import Annotated, Literal

import pytest
from test_one_orm import target, tenant_name, tenant_of  # noqa: F401 (the fixture)
from vector2 import Access, App, Caller, Can, Db, DatabaseError, Deleted, Model, Role, Select, StartupError, key, provider, query, rule, unit

from data_common import app_on, tables
from vector2.data.group import Avg, CountRows, Max, Min, Sum
from vector2.data.port import features


class Sale(Model, table="data_sales", tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    state: Literal["open", "done"] = "open"
    pieces: int = 0
    ratio: float = 0.0
    total: Decimal
    day: date
    note: str | None = None
    extra: int | None = None
    gone: Deleted = None


@dataclass
class ByState:
    state: str
    sales: Annotated[int, CountRows()]
    total: Annotated[Decimal, Sum(Sale.total)]
    pieces: Annotated[int, Sum(Sale.pieces)]
    average: Annotated[Decimal, Avg(Sale.total)]
    mean: Annotated[float, Avg(Sale.pieces)]
    least: Annotated[Decimal, Min(Sale.total)]
    most: Annotated[Decimal, Max(Sale.total)]
    first: Annotated[date, Min(Sale.day)]
    last: Annotated[date, Max(Sale.day)]


@dataclass
class Numbers:
    sales: Annotated[int, CountRows()]
    pieces: Annotated[int | None, Sum(Sale.pieces)]
    extra: Annotated[int | None, Sum(Sale.extra)]


@dataclass
class ByTwo:
    owner: str
    state: str
    sales: Annotated[int, CountRows()]


@dataclass
class ByPrice:
    total: Decimal
    sales: Annotated[int, CountRows()]


def sale(owner="ann", state="open", pieces=1, total="1.10", day=1, **more) -> Sale:
    return Sale(owner=owner, state=state, pieces=pieces, total=Decimal(total), day=date(2026, 1, day), **more)


def _decimals(target) -> bool:
    return features.ADAPTERS[target.kind].features["decimal_sum"]


async def filled(db: Db) -> None:
    await db.add(sale(total="0.10", pieces=1, day=3))
    await db.add(sale(total="0.20", pieces=2, day=1, extra=5))
    await db.add(sale("bob", "done", total="10.05", pieces=4, day=9))


async def test_groups_are_typed_exact_and_of_one_tenant(target) -> None:
    if not _decimals(target):
        pytest.skip("no exact decimal sum")
    async with tables(target, Sale) as db:
        with tenant_of(tenant_name()):
            await db.add(sale(total="999", pieces=99))
        with tenant_of(tenant_name()):
            await filled(db)
            rows = await db.group(ByState, Sale)
            assert [r.state for r in rows] == ["done", "open"]
            done, open_ = rows
            assert (done.sales, done.total, done.pieces) == (1, Decimal("10.05"), 4)
            assert (open_.sales, open_.total, open_.pieces) == (2, Decimal("0.30"), 3)
            assert type(open_.total) is Decimal and type(open_.pieces) is int
            assert open_.average == Decimal("0.15") and open_.mean == 1.5
            assert (open_.least, open_.most) == (Decimal("0.10"), Decimal("0.20"))
            assert (open_.first, open_.last) == (date(2026, 1, 1), date(2026, 1, 3))
            assert [r.state for r in await db.group(ByState, Select(Sale).order(Sale.state.desc()))] == ["open", "done"]
            assert len(await db.group(ByState, Select(Sale).limit(1))) == 1
            assert await db.sum(Sale.total) == Decimal("10.35")
            assert await db.sum(Sale.total, Select(Sale).where(Sale.owner == "bob")) == Decimal("10.05")


async def test_numbers_and_their_nothing(target) -> None:
    async with tables(target, Sale) as db:
        with tenant_of(tenant_name()):
            assert await db.group(Numbers, Sale) == [Numbers(0, None, None)]
            assert await db.sum(Sale.pieces) == 0
            assert await db.avg(Sale.pieces) is None and await db.max(Sale.day) is None
            await filled(db)
            assert await db.group(Numbers, Sale) == [Numbers(3, 7, 5)]
            assert await db.avg(Sale.pieces) == pytest.approx(7 / 3)
            assert await db.min(Sale.pieces) == 1 and await db.max(Sale.owner) == "bob"
            assert await db.min(Sale.day) == date(2026, 1, 1)
            assert await db.min(Sale.total) == Decimal("0.10")
            assert await db.max(Sale.total) == Decimal("10.05")
            two = await db.group(ByTwo, Sale)
            assert [(r.owner, r.state, r.sales) for r in two] == [("ann", "open", 2), ("bob", "done", 1)]
            prices = await db.group(ByPrice, Sale)
            assert [(r.total, r.sales) for r in prices] == [(Decimal("0.1"), 1), (Decimal("0.2"), 1), (Decimal("10.05"), 1)]


async def test_deleted_rows_and_too_many_groups(target) -> None:
    async with tables(target, Sale) as db:
        with tenant_of(tenant_name()):
            await filled(db)
            gone = await db.add(sale("cid", pieces=100))
            await db.delete(gone)
            assert await db.sum(Sale.pieces) == 7
            assert await db.max(Sale.owner) == "bob"


async def test_decimal_sum_is_refused_where_it_cannot_be_exact(target) -> None:
    if _decimals(target):
        pytest.skip("this database adds decimals exactly")
    async with tables(target, Sale) as db:
        with tenant_of(tenant_name()):
            await filled(db)
            with pytest.raises(DatabaseError, match="decimal"):
                await db.sum(Sale.total)


async def test_more_than_a_thousand_groups_need_a_limit(tmp_path) -> None:
    from test_one_orm import DatabaseSettings, Target

    target = Target("sqlite", DatabaseSettings(name="many.db", kind="sqlite"), tmp_path, str(tmp_path))
    async with tables(target, Sale) as db:
        with tenant_of("acme"):
            async with db.transaction():
                for n in range(1001):
                    await db.add(sale(owner=f"o{n:04}"))
            with pytest.raises(DatabaseError, match="limit"):
                await db.group(ByTwo, Sale)
            assert len(await db.group(ByTwo, Select(Sale).limit(2000))) == 1001


@pytest.mark.parametrize("fields, message", [
    ({"state": int, "sales": Annotated[int, CountRows()]}, "another type"),
    ({"nothing": str, "sales": Annotated[int, CountRows()]}, "no field"),
    ({"note": str, "sales": Annotated[int, CountRows()]}, "NULL"),
    ({"sales": Annotated[str, CountRows()]}, "int"),
    ({"total": Annotated[float | None, Sum(Sale.total)]}, "Decimal"),
    ({"total": Annotated[Decimal, Sum(Sale.total)]}, "None"),
    ({"state": str, "total": Annotated[int, Sum(Sale.extra)]}, "NULL"),
    ({"total": Annotated[str | None, Sum(Sale.owner)]}, "int, float or decimal"),
    ({"state": str}, "needs a CountRows"),
    ({"sales": Annotated[int, CountRows]}, "brackets"),
])
async def test_a_wrong_result_class_is_refused(fields, message, tmp_path) -> None:
    from dataclasses import make_dataclass

    from vector2.data.group import view_of

    with pytest.raises(StartupError, match=message):
        view_of(make_dataclass(f"W{uuid.uuid4().hex}", list(fields.items())), Sale)


# The `only` rule of a route, on every database.


class SalesCan(Can):
    MINE = "sales:mine"


class Seller(Role):
    can = SalesCan.MINE


@rule(SalesCan.MINE)
class OwnSales:
    def only(self, user: Caller):
        return Sale.owner == user.user_id


@provider
def access() -> Access:
    return Access(roles=[Seller], rules=[OwnSales])


@unit
class Report:
    db: Db

    @query(allow=SalesCan.MINE)
    async def total(self) -> list[int]:
        rows = await self.db.group(ByTwo, Sale)
        one = await self.db.sum(Sale.pieces, Select(Sale).where(Sale.pieces > 0))
        return [sum(r.sales for r in rows), one, await self.db.max(Sale.pieces)]


async def test_a_rule_with_only_filters_every_group(target) -> None:
    tenant = tenant_name()
    async with tables(target, Sale) as db:
        with tenant_of(tenant):
            await filled(db)
    tokens = {"ann": Caller(tenant, "ann", ("seller",)), "bob": Caller(tenant, "bob", ("seller",))}
    async with app_on(target, App(Report, tokens=tokens)) as api:
        assert (await api.call("Report.total", token="ann")).json == [2, 3, 2]
        assert (await api.call("Report.total", token="bob")).json == [1, 4, 4]
