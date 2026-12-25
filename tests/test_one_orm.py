"""One ORM, one suite: the same tests run on every database.

sqlite always runs. postgres uses the `database` fixture. mysql, mongodb and
neo4j run only when their variable holds a URL such as
scheme://user:password@host:port/name, else they skip with the reason:

    VECTOR_TEST_MYSQL, VECTOR_TEST_MONGO (a replica set), VECTOR_TEST_NEO4J

Feature differences are read from `features.ADAPTERS[kind].features`, never
from the kind name. The tests use only the public Db and Repo API.
"""

import asyncio
import contextlib
import decimal
import os
import random
import types
import urllib.parse
import uuid
from dataclasses import dataclass, replace
from datetime import UTC, date, datetime, timedelta, timezone
from typing import Annotated, Any, Literal

import pytest
from vector2 import (
    Children,
    Conflict,
    Count,
    Db,
    DatabaseError,
    Deleted,
    Invalid,
    MaxLen,
    Model,
    NotFound,
    Range,
    Ref,
    Select,
    Through,
    key,
    now,
    version,
)
from vector2.config.secret import Secret
from vector2.config.settings import Config, DatabaseSettings
from vector2.core.errors import DatabaseError
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data import repo as repo_module
from vector2.data.db import open_db
from vector2.data.model import meta_of
from vector2.data.port import features
from vector2.data.repo import Repo
from vector2.data.soft import restore, with_deleted


class OneCustomer(Model, table="one_orm_customers", tenant=True, unique=[("email",)]):
    id: int = key()
    tenant_id: str
    email: str
    name: str


class OneOrder(Model, table="one_orm_orders", tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    number: str
    customer_id: Annotated[int, Ref(OneCustomer)]
    state: Literal["open", "done"] = "open"
    amount: int = 0
    created: datetime = now()
    row_version: int = version()


class OneNote(Model, table="one_orm_notes", tenant=True):
    id: int = key()
    tenant_id: str
    order_id: Annotated[int, Ref(OneOrder, on_delete="cascade")]
    body: str


class OneTag(Model, table="one_orm_tags", tenant=True):
    id: int = key()
    tenant_id: str
    label: str
    customer_id: Annotated[int | None, Ref(OneCustomer, on_delete="set_null")] = None


class OneMemo(Model, table="one_orm_memos", tenant=True):
    id: int = key()
    tenant_id: str
    body: str
    deleted_at: Deleted = None


@dataclass
class Detail:
    count: int
    label: str


class OneValue(Model, table="one_orm_values", tenant=True):
    id: int = key()
    tenant_id: str
    amount: decimal.Decimal
    ident: uuid.UUID
    day: date
    at: datetime
    flag: bool
    payload: Detail
    items: list[str]
    level: Literal["low", "high"]


class OneBranch(Model, table="one_orm_branches", tenant=True):
    id: int = key()
    tenant_id: str
    name: str
    deleted_at: Deleted = None


class OneTicket(Model, table="one_orm_tickets", tenant=True):
    id: int = key()
    tenant_id: str
    branch_id: Annotated[int, Ref(OneBranch)]


class OneRule(Model, table="one_orm_rules", tenant=True):
    id: int = key()
    tenant_id: str
    qty: Annotated[int, Range(0, 10)] = 0
    code: Annotated[str, MaxLen(3)] = "abc"


class OneAmount(Model, table="one_orm_amounts", tenant=True):
    id: int = key()
    tenant_id: str
    amount: decimal.Decimal


class OneShelf(Model, table="one_orm_shelves", tenant=True):
    id: int = key()
    tenant_id: str
    name: str
    opened: date | None = None


class OneBook(Model, table="one_orm_books", tenant=True):
    id: int = key()
    tenant_id: str
    shelf_id: Annotated[int, Ref(OneShelf, on_delete="cascade")]
    title: Annotated[str, MaxLen(9000)]
    price: decimal.Decimal
    ident: uuid.UUID
    at: datetime
    day: date | None = None
    level: Literal["low", "high"] = "low"
    payload: Detail
    deleted_at: Deleted = None


class OneSample(Model, table="one_orm_samples", tenant=True):
    id: int = key()
    tenant_id: str
    shelf_id: Annotated[int, Ref(OneShelf, on_delete="cascade")]
    ratio: float
    big: int
    flag: bool
    text: str
    words: list[str]
    detail: Detail | None = None
    note: str | None = None
    maybe: float | None = None
    at: datetime


class OneMark(Model, table="one_orm_marks", tenant=True):
    id: int = key()
    tenant_id: str
    sample_id: Annotated[int, Ref(OneSample, on_delete="cascade")]


class OneReader(Model, table="one_orm_readers", tenant=True):
    id: int = key()
    tenant_id: str
    name: str
    deleted_at: Deleted = None


class OneLoan(Model, table="one_orm_loans", tenant=True):
    id: int = key()
    tenant_id: str
    shelf_id: Annotated[int, Ref(OneShelf, on_delete="cascade")]
    reader_id: Annotated[int, Ref(OneReader, on_delete="cascade")]


@dataclass
class BookView:
    id: int
    title: str
    price: decimal.Decimal
    ident: uuid.UUID
    at: datetime
    day: date | None
    level: str
    payload: Detail


@dataclass
class ShelfFull:
    id: int
    name: str
    opened: date | None
    books: Annotated[list[BookView], Children(OneBook.shelf_id, by=OneBook.title.desc())]
    prices: Annotated[list[decimal.Decimal], Children(OneBook.shelf_id, only=OneBook.price)]
    readers: Annotated[list[OneReader], Through(OneLoan.shelf_id, OneLoan.reader_id, by=OneReader.name)]
    loans: Annotated[int, Count(OneLoan.shelf_id)]


@dataclass
class ShelfSamples:
    id: int
    samples: Annotated[list[OneSample], Children(OneSample.shelf_id)]
    ratios: Annotated[list[float], Children(OneSample.shelf_id, only=OneSample.ratio)]


@dataclass
class SampleHead:
    id: int
    ratio: float
    flag: bool
    words: list[str]
    detail: Detail | None
    maybe: float | None
    marks: Annotated[int, Count(OneMark.sample_id)]


@dataclass
class ShortShelf:
    books: Annotated[list[int], Children(OneBook.shelf_id, only=OneBook.id), MaxLen(1)]

MODELS = (
    OneShelf,
    OneBook,
    OneSample,
    OneMark,
    OneReader,
    OneLoan,
    OneAmount,
    OneRule,
    OneCustomer,
    OneOrder,
    OneNote,
    OneTag,
    OneMemo,
    OneValue,
    OneBranch,
    OneTicket,
)

# Environment variable per backend that needs a server.
SERVERS = {
    "mysql": "VECTOR_TEST_MYSQL",
    "mongodb": "VECTOR_TEST_MONGO",
    "neo4j": "VECTOR_TEST_NEO4J",
}
KINDS = ("sqlite", "postgres", "mysql", "mongodb", "neo4j")
_made: set[object] = set()


class Target:
    """One backend for one test: its settings, and the folder for file databases."""

    def __init__(self, kind: str, settings: DatabaseSettings, folder, name: object):
        self.kind = kind
        self.settings = settings
        self.folder = folder
        self.name = name

    def open(self):
        return open_db(self.settings, self.folder)


def settings_from_url(kind: str, url: str) -> DatabaseSettings:
    parts = urllib.parse.urlsplit(url)
    return DatabaseSettings(
        name=parts.path.lstrip("/"),
        kind=kind,
        user=urllib.parse.unquote(parts.username or ""),
        password=Secret(urllib.parse.unquote(parts.password))
        if parts.password
        else None,
        host=parts.hostname or "127.0.0.1",
        port=parts.port,
        tls="off",
    )


@pytest.fixture(params=KINDS)
def target(request, tmp_path):
    kind = request.param
    if kind == "sqlite":
        return Target(
            kind,
            DatabaseSettings(name="one.db", kind="sqlite"),
            tmp_path,
            str(tmp_path),
        )
    if kind == "postgres":
        settings = Config({"database": request.getfixturevalue("database")}).database
        return Target(kind, settings, tmp_path, settings.name)
    variable = SERVERS[kind]
    url = os.environ.get(variable, "")
    if not url:
        pytest.skip(
            f"{variable} is not set: the {kind} run needs a URL such as scheme://user:password@host:port/name"
        )
    return Target(kind, settings_from_url(kind, url), tmp_path, url)


def _reset_mysql(target: Target) -> None:
    """MySQL keeps its tables between runs and refuses to create one that exists, so the
    shared tables are dropped before a run creates them."""
    import pymysql

    settings = target.settings
    connection = pymysql.connect(
        host=settings.host,
        port=settings.port,
        user=settings.user,
        password=settings.password.reveal() if settings.password else "",
        database=settings.name,
        autocommit=True,
    )
    try:
        with connection.cursor() as cursor:
            cursor.execute("SET FOREIGN_KEY_CHECKS = 0")
            for model in MODELS:
                cursor.execute(f"DROP TABLE IF EXISTS `{meta_of(model).table}`")
            cursor.execute("SET FOREIGN_KEY_CHECKS = 1")
    finally:
        connection.close()


async def ready(target: Target, db: Db) -> None:
    """Creates the tables once per database: SQL refuses tables that exist."""
    marker = (target.kind, target.name)
    if marker not in _made:
        if target.kind == "mysql":
            _reset_mysql(target)
        await db.create_tables(*MODELS)
        _made.add(marker)


def fresh_model(name: str) -> type[Model]:
    """A model with a table of its own, so its first keys are the first keys of a table."""
    suffix = uuid.uuid4().hex[:10]

    def body(namespace: dict[str, Any]) -> None:
        namespace["__annotations__"] = {
            "id": int,
            "tenant_id": str,
            "quantity": int,
            "row_version": int,
        }
        namespace["id"] = key()
        namespace["row_version"] = version()

    return types.new_class(
        f"{name}{suffix}",
        (Model,),
        {"table": f"one_orm_fresh_{suffix}", "tenant": True},
        body,
    )


@contextlib.contextmanager
def tenant_of(name: str):
    """A request of this tenant, as a database route makes one. Tests only."""
    token = batch._request.set(batch._Request("test", Caller(name), False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


def tenant_name() -> str:
    return f"t{uuid.uuid4().hex[:10]}"


def repo_of(db: Db, model: type[Model]):
    found = Repo[model]()
    found.db = db
    return found


async def customer(db: Db, name: str = "Ann") -> OneCustomer:
    return await repo_of(db, OneCustomer).add(
        OneCustomer(email=f"{uuid.uuid4().hex}@example.test", name=name)
    )


async def order(db: Db, buyer: OneCustomer, **fields: Any) -> OneOrder:
    number = fields.pop("number", None) or f"N-{uuid.uuid4().hex[:8]}"
    return await repo_of(db, OneOrder).add(
        OneOrder(number=number, customer_id=buyer.id, **fields)
    )


# Reads and writes


async def test_add_get_save_remove(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            orders = repo_of(db, OneOrder)
            first = await orders.add(
                OneOrder(number="A1", customer_id=buyer.id, amount=5)
            )
            assert first.id is not None
            assert (await orders.get(first.id)).number == "A1"
            saved = await orders.save(replace(first, state="done"))
            assert saved.state == "done"
            assert (await orders.get(first.id)).state == "done"
            await orders.remove(saved)
            assert await orders.find(id=first.id).first() is None
            with pytest.raises(NotFound):
                await orders.get(first.id)


async def test_filters(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            await order(db, buyer, number="50%_off\\x", amount=10, state="open")
            await order(db, buyer, number="plain", amount=20, state="done")
            await order(db, buyer, number="A-100", amount=30, state="open")
            select = Select(OneOrder)
            assert len(await db.all(select.where(OneOrder.state == "open"))) == 2
            assert len(await db.all(select.where(OneOrder.state != "open"))) == 1
            assert len(await db.all(select.where(OneOrder.amount < 25))) == 2
            assert len(await db.all(select.where(OneOrder.amount >= 20))) == 2
            assert (
                len(await db.all(select.where(OneOrder.number.in_(["plain", "A-100"]))))
                == 2
            )
            assert len(await db.all(select.where(OneOrder.number.contains("%_")))) == 1
            assert (
                len(await db.all(select.where(OneOrder.number.contains("_off")))) == 1
            )
            assert (
                len(await db.all(select.where(OneOrder.number.starts_with("A-")))) == 1
            )
            assert len(await db.all(select.where(OneOrder.number.contains("%")))) == 1
            assert len(await db.all(select.where(OneOrder.number.contains("\\")))) == 1
            assert len(await db.all(select.where(~(OneOrder.state == "open")))) == 1
            both = (OneOrder.state == "open") & (OneOrder.amount > 15)
            either = (OneOrder.state == "done") | (OneOrder.amount == 10)
            assert len(await db.all(select.where(both))) == 1
            assert len(await db.all(select.where(either))) == 2
            tags = repo_of(db, OneTag)
            await tags.add(OneTag(label="loose"))
            await tags.add(OneTag(label="tied", customer_id=buyer.id))
            assert (
                len(await db.all(Select(OneTag).where(OneTag.customer_id == None))) == 1
            )
            assert (
                len(await db.all(Select(OneTag).where(OneTag.customer_id != None))) == 1
            )


async def test_search_ignores_case_and_keeps_wildcards_plain(target: Target) -> None:
    """ASCII letters on every database. `%`, `_` and `\\` are plain text."""
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            await order(db, buyer, number="50%_Off\\x", amount=10, state="open")
            await order(db, buyer, number="plain", amount=20, state="done")
            await order(db, buyer, number="A-100", amount=30, state="open")
            select = Select(OneOrder)
            number = OneOrder.number

            async def numbers(condition) -> set[str]:
                return {row.number for row in await db.all(select.where(condition))}

            assert await numbers(number.icontains("OFF")) == {"50%_Off\\x"}
            assert await numbers(number.icontains("%_off")) == {"50%_Off\\x"}
            assert await numbers(number.icontains("PLAIN")) == {"plain"}
            assert await numbers(number.icontains("a-1")) == {"A-100"}
            assert await numbers(number.icontains("%")) == {"50%_Off\\x"}
            assert await numbers(number.icontains("\\")) == {"50%_Off\\x"}
            assert await numbers(number.icontains("zzz")) == set()
            assert await numbers(number.istarts_with("a-")) == {"A-100"}
            assert await numbers(number.istarts_with("50%")) == {"50%_Off\\x"}
            assert await numbers(number.istarts_with("%")) == set()


async def test_order_limit_first_count_exists(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            for number, amount in (("b", 2), ("a", 3), ("c", 1)):
                await order(db, buyer, number=number, amount=amount)
            ordered = await db.all(Select(OneOrder).order(OneOrder.amount.desc()))
            assert [row.amount for row in ordered] == [3, 2, 1]
            assert [
                row.number
                for row in await db.all(
                    Select(OneOrder).order(OneOrder.number).limit(2)
                )
            ] == ["a", "b"]
            assert (await db.first(Select(OneOrder).order(OneOrder.amount))).amount == 1
            assert await db.count(Select(OneOrder)) == 3
            assert await db.count(Select(OneOrder).where(OneOrder.amount > 1)) == 2
            assert await db.counts(OneOrder, OneOrder.number == "a", OneOrder.amount > 1, OneOrder.amount > 9) == [3, 1, 2, 0]
            some = Select(OneOrder).where(OneOrder.amount < 3)
            assert await db.counts(some, ~(OneOrder.number == "b") | OneOrder.number.icontains("B")) == [2, 2]
            assert await db.counts(some.where(OneOrder.amount > 9), OneOrder.number == "a") == [0, 0]
            for wrong in ((), (True,), (OneCustomer.id == 1,)):
                with pytest.raises(TypeError):
                    await db.counts(OneOrder, *wrong)
            assert await db.counts_of(OneOrder.customer_id, buyer.id, OneOrder.amount > 1) == [3, 2]
            with pytest.raises(NotFound):
                await db.counts_of(OneOrder.customer_id, 987_654, OneOrder.amount > 1)
            more = await db.add_all(OneOrder(number=f"m{n}", customer_id=buyer.id, amount=50 + n) for n in range(3))
            assert [row.amount for row in more] == [50, 51, 52]
            assert await db.count(Select(OneOrder)) == 6
            with pytest.raises(NotFound):
                await db.add_all([OneOrder(number="n1", customer_id=buyer.id), OneOrder(number="n2", customer_id=987_654)])
            assert await db.count(Select(OneOrder)) == 6
            for row in more:
                await db.delete(row)
            orders = repo_of(db, OneOrder)
            assert await orders.exists(number="a")
            assert not await orders.exists(number="zz")


async def test_change_with_bound(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            row = await order(db, buyer, amount=3)
            changed = await db.change(
                OneOrder, row.id, OneOrder.amount.increment(2, most=5)
            )
            assert changed.amount == 5
            with pytest.raises(Conflict):
                await db.change(OneOrder, row.id, OneOrder.amount.increment(1, most=5))
            down = await db.change(OneOrder, row.id, OneOrder.amount.decrement(5))
            assert down.amount == 0
            with pytest.raises(Conflict):
                await db.change(OneOrder, row.id, OneOrder.amount.decrement(1))


async def test_field_rules_on_add_update_and_change(target: Target) -> None:
    """Range and MaxLen hold on every database: SQL by CHECK, MongoDB and Neo4j in Python."""
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            row = await db.add(OneRule(qty=5, code="ab"))
            with pytest.raises(Invalid):
                await db.add(OneRule(qty=11))
            with pytest.raises(Invalid):
                await db.update(row, code="abcd")
            with pytest.raises(Invalid):
                await db.change(OneRule, row.id, OneRule.qty.increment(6))
            kept = await db.get(OneRule, row.id)
            assert kept.qty == 5 and kept.code == "ab"
            changed = await db.change(OneRule, row.id, OneRule.qty.increment(5))
            assert changed.qty == 10
            with pytest.raises(Invalid):
                await db.change(OneRule, row.id, OneRule.qty.increment(1))


async def test_concurrent_adds_get_different_keys(target: Target) -> None:
    """Twenty adds at once, on a table with no rows, get twenty different keys."""
    async with target.open() as db:
        model = fresh_model("Serial")
        await db.create_tables(model)
        with tenant_of(tenant_name()):
            rows = await asyncio.gather(*(db.add(model(quantity=i)) for i in range(20)))
            assert len({row.id for row in rows}) == 20


async def test_concurrent_decrements_stop_at_the_bound(target: Target) -> None:
    """Twenty decrements of 1 on a stock of 10 with bound 0: exactly ten succeed."""
    async with target.open() as db:
        model = fresh_model("Stock")
        await db.create_tables(model)
        with tenant_of(tenant_name()):
            row = await db.add(model(quantity=10))
            results = await asyncio.gather(
                *(
                    db.change(model, row.id, model.quantity.decrement(1))
                    for _ in range(20)
                ),
                return_exceptions=True,
            )
            wins = [r for r in results if not isinstance(r, BaseException)]
            losses = [r for r in results if isinstance(r, BaseException)]
            assert len(wins) == 10, results
            assert all(isinstance(error, Conflict) for error in losses), losses
            assert (await db.get(model, row.id)).quantity == 0


async def test_concurrent_updates_of_one_version_let_one_win(target: Target) -> None:
    """Twenty updates that all read version 1: exactly one wins, the others see a Conflict."""
    async with target.open() as db:
        model = fresh_model("Versioned")
        await db.create_tables(model)
        with tenant_of(tenant_name()):
            row = await db.add(model(quantity=0))
            results = await asyncio.gather(
                *(db.update(row, quantity=i + 1) for i in range(20)),
                return_exceptions=True,
            )
            wins = [r for r in results if not isinstance(r, BaseException)]
            losses = [r for r in results if isinstance(r, BaseException)]
            assert len(wins) == 1, results
            assert all(isinstance(error, Conflict) for error in losses), losses
            stored = await db.get(model, row.id)
            assert stored.quantity == wins[0].quantity
            assert stored.row_version == 2


async def test_a_cancelled_transaction_leaves_nothing_behind(target: Target) -> None:
    async with target.open() as db:
        model = fresh_model("Held")
        await db.create_tables(model)
        started = asyncio.Event()

        async def hold() -> None:
            async with db.transaction():
                await db.add(model(quantity=77))
                started.set()
                await asyncio.sleep(3600)

        with tenant_of(tenant_name()):
            task = asyncio.create_task(hold())
            await started.wait()
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
            assert await db.count(Select(model).where(model.quantity == 77)) == 0
            # The pool and the connection still work after the cancel.
            row = await db.add(model(quantity=1))
            assert (await db.get(model, row.id)).quantity == 1


def fits_every_database(rng: random.Random) -> decimal.Decimal:
    """Random, and within every backend's limits: MySQL keeps 10 places and 28 whole digits."""
    digits = rng.randint(1, 18)
    coefficient = [rng.randint(0, 9) for _ in range(digits)]
    coefficient[0] = rng.randint(1, 9) if rng.random() < 0.9 else 0
    if rng.random() < 0.2:
        coefficient[-1] = 0
    exponent = rng.randint(-10, 10)
    return decimal.Decimal((rng.randint(0, 1), tuple(coefficient), exponent))


async def test_decimals_sort_filter_and_change_exactly(target: Target) -> None:
    """300 random decimals sort and filter as Python does, and a change is exact."""
    rng = random.Random(20261224)
    values = [fits_every_database(rng) for _ in range(300)]
    values += [
        decimal.Decimal(0),
        decimal.Decimal("-0.0000000001"),
        decimal.Decimal("12.50"),
    ]
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            await repo_of(db, OneAmount).add_all(
                [OneAmount(amount=value) for value in values]
            )
            ascending = await db.all(Select(OneAmount).order(OneAmount.amount))
            assert [row.amount for row in ascending] == sorted(values)
            descending = await db.all(Select(OneAmount).order(OneAmount.amount.desc()))
            assert [row.amount for row in descending] == sorted(values, reverse=True)
            for bound in (
                decimal.Decimal("0.5"),
                decimal.Decimal("-3.25"),
                decimal.Decimal("12.5"),
            ):
                assert await db.count(
                    Select(OneAmount).where(OneAmount.amount < bound)
                ) == sum(1 for value in values if value < bound)
                assert await db.count(
                    Select(OneAmount).where(OneAmount.amount >= bound)
                ) == sum(1 for value in values if value >= bound)
            assert (
                await db.count(
                    Select(OneAmount).where(OneAmount.amount == decimal.Decimal("12.5"))
                )
                == 1
            )
            row = await db.add(OneAmount(amount=decimal.Decimal("1.50")))
            up = await db.change(
                OneAmount, row.id, OneAmount.amount.increment(decimal.Decimal("0.25"))
            )
            assert up.amount == decimal.Decimal("1.75")
            with pytest.raises(Conflict):
                await db.change(
                    OneAmount, row.id, OneAmount.amount.decrement(decimal.Decimal(2))
                )
            down = await db.change(
                OneAmount, row.id, OneAmount.amount.decrement(decimal.Decimal("1.75"))
            )
            assert down.amount == 0


async def test_version_conflict(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            orders = repo_of(db, OneOrder)
            first = await order(db, buyer)
            one = await orders.get(first.id)
            two = await orders.get(first.id)
            await orders.save(replace(one, state="done"))
            with pytest.raises(Conflict):
                await orders.save(replace(two, amount=9))


async def test_unique_conflict(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            await order(db, buyer, number="same")
            with pytest.raises(Conflict):
                await order(db, buyer, number="same")


# Tenants


async def test_tenant_isolation_reads_and_writes(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        mine, theirs = tenant_name(), tenant_name()
        with tenant_of(mine):
            buyer = await customer(db)
            row = await order(db, buyer, number="private", amount=1)
        with tenant_of(theirs):
            assert await db.find(OneOrder, row.id) is None
            assert await db.count(Select(OneOrder)) == 0
            assert await db.all(Select(OneOrder)) == []
            with pytest.raises(NotFound):
                await db.get(OneOrder, row.id)
            with pytest.raises(NotFound):
                await db.update(row, amount=2)
            with pytest.raises(NotFound):
                await db.change(OneOrder, row.id, OneOrder.amount.increment(1))
            with pytest.raises(NotFound):
                await db.delete(row)
        with tenant_of(mine):
            assert (await db.get(OneOrder, row.id)).amount == 1


async def test_ref_to_missing_or_other_tenant_row(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        mine, theirs = tenant_name(), tenant_name()
        with tenant_of(mine):
            buyer = await customer(db)
        with tenant_of(theirs):
            with pytest.raises(NotFound):
                await order(db, buyer)
            with pytest.raises(NotFound):
                await order(
                    db, OneCustomer(id=987654321, email="x", name="x", tenant_id="")
                )


# Soft delete


async def test_soft_delete_and_restore(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        memos = repo_of(db, OneMemo)
        with tenant_of(tenant_name()):
            memo = await memos.add(OneMemo(body="keep me"))
            await memos.remove(memo)
            with pytest.raises(NotFound):
                await memos.get(memo.id)
            assert await memos.count() == 0
            assert await memos.exists(body="keep me") is False
            with pytest.raises(NotFound):
                await db.update(memo, body="changed")
            with pytest.raises(NotFound):
                await memos.remove(memo)
            with with_deleted():
                assert (await memos.get(memo.id)).body == "keep me"
                back = await restore(db, memo)
            assert back.deleted_at is None
            assert (await memos.get(memo.id)).body == "keep me"
            assert await memos.count() == 1


async def test_ref_to_soft_deleted_target_is_allowed(target: Target) -> None:
    """As on PostgreSQL: a soft-deleted row still exists, so a new row may point at it."""
    async with target.open() as db:
        await ready(target, db)
        branches = repo_of(db, OneBranch)
        with tenant_of(tenant_name()):
            branch = await branches.add(OneBranch(name="old"))
            await branches.remove(branch)
            ticket = await repo_of(db, OneTicket).add(OneTicket(branch_id=branch.id))
            assert (await repo_of(db, OneTicket).get(ticket.id)).branch_id == branch.id


# Transactions


async def test_add_all_is_all_or_nothing(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            orders = repo_of(db, OneOrder)
            rows = [
                OneOrder(number="one", customer_id=buyer.id),
                OneOrder(number="one", customer_id=buyer.id),
            ]
            with pytest.raises(Conflict):
                await orders.add_all(rows)
            assert await orders.count() == 0
            stored = await orders.add_all(
                [
                    OneOrder(number="x1", customer_id=buyer.id),
                    OneOrder(number="x2", customer_id=buyer.id),
                ]
            )
            assert len(stored) == 2 and all(row.id is not None for row in stored)
            assert await orders.count() == 2


async def test_transaction_rolled_back_by_exception(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            with pytest.raises(RuntimeError):
                async with db.transaction():
                    await order(db, buyer, number="gone")
                    raise RuntimeError("stop")
            assert await db.count(Select(OneOrder)) == 0


# Relations


async def test_delete_follows_on_delete(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            busy = await order(db, buyer)
            with pytest.raises(Conflict):
                await repo_of(db, OneCustomer).remove(buyer)
            await repo_of(db, OneNote).add(OneNote(order_id=busy.id, body="note"))
            await repo_of(db, OneOrder).remove(busy)
            assert await db.count(Select(OneNote)) == 0
            tag = await repo_of(db, OneTag).add(OneTag(label="t", customer_id=buyer.id))
            await repo_of(db, OneCustomer).remove(buyer)
            assert (await repo_of(db, OneTag).get(tag.id)).customer_id is None


async def test_linked_loads_targets_in_chunks(
    target: Target, monkeypatch: pytest.MonkeyPatch
) -> None:
    async with target.open() as db:
        await ready(target, db)
        monkeypatch.setattr(repo_module, "LINKED_KEYS", 2)
        with tenant_of(tenant_name()):
            people = [await customer(db, name=f"n{i}") for i in range(3)]
            orders = [await order(db, person) for person in people]
            found = await repo_of(db, OneOrder).linked(orders, OneOrder.customer_id)
            assert {key: value.name for key, value in found.items()} == {
                p.id: p.name for p in people
            }
        with tenant_of(tenant_name()):
            assert (
                await repo_of(db, OneOrder).linked(orders, OneOrder.customer_id) == {}
            )


# Column types


async def test_column_round_trip(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        values = repo_of(db, OneValue)
        when = datetime(2026, 12, 24, 10, 30, 15, 123456, tzinfo=UTC)
        with tenant_of(tenant_name()):
            row = await values.add(
                OneValue(
                    amount=decimal.Decimal("12.50"),
                    ident=uuid.UUID(int=7),
                    day=date(2026, 2, 28),
                    at=when,
                    flag=True,
                    payload=Detail(count=1, label="x"),
                    items=["p", "q"],
                    level="high",
                )
            )
            back = await values.get(row.id)
            assert back.amount == decimal.Decimal("12.5")
            assert back.ident == uuid.UUID(int=7)
            assert back.day == date(2026, 2, 28)
            assert back.flag is True
            assert back.payload == Detail(count=1, label="x")
            assert back.items == ["p", "q"]
            assert back.level == "high"
            if features.ADAPTERS[target.kind].features.get("microsecond_times", False):
                assert back.at == when
            else:
                assert back.at == when.replace(microsecond=123000)


async def test_decimal_and_time_order_and_equality(target: Target) -> None:
    async with target.open() as db:
        await ready(target, db)
        values = repo_of(db, OneValue)
        base = datetime(2026, 12, 24, 10, 0, 0, 500000, tzinfo=UTC)
        with tenant_of(tenant_name()):
            ids = []
            # "10" must come after "9": numbers, not text.
            for amount, shift in (("9", 0), ("10", 1), ("100", 2)):
                row = await values.add(
                    OneValue(
                        amount=decimal.Decimal(amount),
                        ident=uuid.uuid4(),
                        day=date(2026, 1, 1),
                        at=base + timedelta(hours=shift),
                        flag=False,
                        payload=Detail(count=0, label=""),
                        items=[],
                        level="low",
                    )
                )
                ids.append(row.id)
            # The same instant, written with another offset, must match the UTC one.
            zoned = base.astimezone(timezone(timedelta(hours=2)))
            select = Select(OneValue)
            assert len(await db.all(select.where(OneValue.at == zoned))) == 1
            if features.ADAPTERS[target.kind].features.get("decimal_order", False):
                below = await db.all(select.where(OneValue.amount < 50))
                assert sorted(row.amount for row in below) == [
                    decimal.Decimal(9),
                    decimal.Decimal(10),
                ]
                ordered = await db.all(select.order(OneValue.amount))
                assert [row.amount for row in ordered] == [
                    decimal.Decimal(x) for x in ("9", "10", "100")
                ]
            else:
                with pytest.raises(TypeError):
                    await db.all(select.where(OneValue.amount < 50))
                with pytest.raises(TypeError):
                    await db.all(select.order(OneValue.amount))
            assert (
                len(
                    await db.all(
                        select.where(OneValue.amount == decimal.Decimal("10.0"))
                    )
                )
                == 1
            )
            later = await db.all(
                select.where(OneValue.at > base).order(OneValue.at.desc())
            )
            assert [row.id for row in later] == [ids[2], ids[1]]


def test_rows_written_by_0_2_0_still_read() -> None:
    """Old forms are read, though they do not compare with new rows (see docs/dev/data.md)."""
    from vector2.data.port import codec

    old_time = codec.from_sql("timestamptz", "2026-12-24T10:00:00.5+00:00")
    assert old_time == datetime(2026, 12, 24, 10, 0, 0, 500000, tzinfo=UTC)
    assert codec.from_sql("numeric", "12.50") == decimal.Decimal("12.5")


def test_mysql_refuses_decimals_it_would_round() -> None:
    """DECIMAL(38,10) rounds silently past 10 places, so such a value is refused."""
    from vector2.core.errors import Invalid
    from vector2.data.port import codec

    assert codec.to_sql("numeric", decimal.Decimal("1.5"), "mysql") == decimal.Decimal(
        "1.5"
    )
    with pytest.raises(Invalid):
        codec.to_sql("numeric", decimal.Decimal("1.12345678901"), "mysql")
    with pytest.raises(Invalid):
        codec.to_sql("numeric", decimal.Decimal("1" * 29), "mysql")


async def test_set_many_moves_rows_in_one_update(target: Target) -> None:
    """Many rows get their own typed value in one call. All or none, tenant-safe."""
    async with target.open() as db:
        if not features.ADAPTERS[target.kind].features.get("set_many", False):
            with pytest.raises(DatabaseError, match="has no set_many"):
                await db.set_many(OneOrder, OneOrder.amount, {1: 10}, keep_version=True)
            return
        await ready(target, db)
        with tenant_of(tenant_name()):
            buyer = await customer(db)
            first = await order(db, buyer, number="move-1", amount=1)
            second = await order(db, buyer, number="move-2", amount=2)
            before = {row.id: row.row_version for row in await db.all(Select(OneOrder))}
            moved = await db.set_many(
                OneOrder, OneOrder.amount, {first.id: 10, second.id: 20}, keep_version=True
            )
            assert {row.amount for row in moved} == {10, 20}
            assert {row.id: row.row_version for row in await db.all(Select(OneOrder))} == before
            # A row of another tenant, though its id is given, never changes.
            other = tenant_name()
            with tenant_of(other):
                other_buyer = await customer(db)
                stranger = await order(db, other_buyer, number="move-x", amount=5)
            with pytest.raises(NotFound):
                await db.set_many(
                    OneOrder, OneOrder.amount, {first.id: 99, stranger.id: 99}, keep_version=True
                )
            assert (await db.get(OneOrder, first.id)).amount == 10
            with tenant_of(other):
                assert (await db.get(OneOrder, stranger.id)).amount == 5
            with pytest.raises(TypeError, match="keep_version"):
                await db.set_many(OneOrder, OneOrder.amount, {first.id: 1})
            # The customer may belong to another tenant, so only `update` sets it.
            with pytest.raises(Invalid, match="tenant reference"):
                await db.set_many(
                    OneOrder, OneOrder.customer_id, {first.id: other_buyer.id}, keep_version=True
                )
            back = await db.set_many(OneOrder, OneOrder.amount, {second.id: 2, first.id: 1}, keep_version=True)
            assert [row.id for row in back] == [second.id, first.id]
            with pytest.raises(Invalid, match="up to 1000"):
                await db.set_many(
                    OneOrder, OneOrder.amount, {i: 1 for i in range(1001)}, keep_version=True
                )


async def test_load_gives_a_row_with_its_children(target: Target) -> None:
    from vector2.data.query_observer import Observer, observing

    observer = Observer()
    async with observing(observer), target.open() as db:
        await ready(target, db)
        # MongoDB keeps milliseconds, so the time has no more.
        at = datetime(2026, 12, 24, 10, 0, 0, 120000, tzinfo=UTC)
        with tenant_of(tenant_name()):
            shelf = await db.add(OneShelf(name="a", opened=date(2026, 1, 2)))
            empty = await db.add(OneShelf(name="empty"))
            made = []
            for i, title in enumerate(("b" * 8000, "a \"quoted\" \\ é 日本", "c", "gone")):
                made.append(await db.add(OneBook(
                    shelf_id=shelf.id, title=title, price=decimal.Decimal("12.5") + i, ident=uuid.UUID(int=i),
                    at=at + timedelta(seconds=i), day=date(2026, 1, 1 + i) if i else None,
                    level="high" if i else "low", payload=Detail(i, "x"),
                )))
            await db.delete(made.pop())
            readers = [await db.add(OneReader(name=name)) for name in ("Zoe", "Ann", "Gone")]
            for reader in (*readers, readers[1]):  # Ann twice: she is one reader
                await db.add(OneLoan(shelf_id=shelf.id, reader_id=reader.id))
            await db.delete(readers[2])

            with observer.queries(at_most=1) as statements:
                full = await db.load(ShelfFull, shelf.id)
            assert statements.count == 1
            assert (type(full), full.id, full.name, full.opened) == (ShelfFull, shelf.id, "a", date(2026, 1, 2))
            assert full.books == [
                BookView(b.id, b.title, b.price, b.ident, b.at, b.day, b.level, b.payload)
                for b in (made[2], made[0], made[1])
            ]
            assert full.prices == [decimal.Decimal(text) for text in ("12.5", "13.5", "14.5")]
            assert full.readers == [readers[1], readers[0]]
            assert full.loans == 4
            with observer.queries(at_most=1) as statements:
                with pytest.raises(DatabaseError, match="column books: has more than 1 rows"):
                    await db.load(ShortShelf, shelf.id)
            assert statements.count == 1
            assert await db.load(ShelfFull, empty.id) == ShelfFull(empty.id, "empty", None, [], [], [], 0)

            class Rollback(Exception):
                pass

            with pytest.raises(Rollback):
                async with db.transaction():
                    await db.add(OneLoan(shelf_id=shelf.id, reader_id=readers[0].id))
                    with observer.queries(at_most=1) as statements:
                        assert (await db.load(ShelfFull, shelf.id)).loans == 5
                    assert statements.count == 1
                    raise Rollback
            assert await db.load(ShelfFull, shelf.id) == full
            with pytest.raises(NotFound, match="no such OneShelf"):
                await db.load(ShelfFull, 10**9)
        with tenant_of(tenant_name()), pytest.raises(NotFound):
            await db.load(ShelfFull, shelf.id)


async def test_load_keeps_every_value_exactly(target: Target) -> None:
    from vector2.data.view import load_in_parts, view_of

    at = datetime(2026, 12, 24, 23, 59, 59, 999000, tzinfo=UTC)
    values = [
        (0.1 + 0.2, 2**63 - 1, True, 'quote " back \\ line \n tab \t', ["a", 'b"c'], 1 / 3),
        (-1.0, -(2**63), False, "\u00e9 \u4e2d \U0001f600 '", [], None),
        (123456789.12345679, 0, True, "", ["\u00e9"], 5e-324),
        (1.7976931348623157e308, 2**53 + 1, False, "null", ["null", ""], 0.0),
    ]
    async with target.open() as db:
        await ready(target, db)
        with tenant_of(tenant_name()):
            shelf = await db.add(OneShelf(name="a"))
            made = [
                await db.add(OneSample(shelf_id=shelf.id, ratio=ratio, big=big, flag=flag, text=text, words=words,
                                       detail=Detail(1, "x") if flag else None, maybe=maybe, at=at))
                for ratio, big, flag, text, words, maybe in values
            ]
            full = await db.load(ShelfSamples, shelf.id)
            assert full.samples == made
            assert full.ratios == [ratio for ratio, *_ in values]
            assert full == await load_in_parts(db, view_of(ShelfSamples), shelf.id)
            assert [type(row.flag) for row in full.samples] == [bool] * len(values)
            await db.add(OneMark(sample_id=made[0].id))
            for row, marks in zip(made, [1, 0, 0, 0], strict=True):
                head = await db.load(SampleHead, row.id)
                assert head == SampleHead(row.id, row.ratio, row.flag, row.words, row.detail, row.maybe, marks)
