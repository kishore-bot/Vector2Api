"""`Repo[T]` over the real PostgreSQL: the built-in methods, tenant scoping,
transactions, custom repositories and their injection into units."""

import contextlib
import dataclasses
from typing import Annotated

import pytest

from vector2 import Db, Forbidden, Model, NotFound, StartupError, Unique, VectorError, key, unit
from vector2.config.settings import Config
from vector2.core.graph import Graph
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.repo import Repo, repo


class RepoOrder(Model, table="repo_orders"):
    id: int = key()
    number: Annotated[str, Unique()]
    amount: int
    state: str = "open"


class RepoTicket(Model, table="repo_tickets", tenant=True):
    id: int = key()
    tenant_id: str
    title: str


@contextlib.contextmanager
def as_tenant(name: str):
    """A request of this tenant, as a database route makes one. Tests only."""
    token = batch._request.set(batch._Request("test", Caller(name), False, set()))
    try:
        yield
    finally:
        batch._request.reset(token)
        batch.clear()


@repo
class TicketRepo(Repo[RepoTicket]):
    async def titled(self, title: str) -> list[RepoTicket]:
        return await self.find(title=title).all()


async def test_built_in_methods(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(RepoOrder)
        orders = Repo[RepoOrder]()
        orders.db = db
        first = await orders.add(RepoOrder(number="A1", amount=5))
        assert (await orders.get(first.id)).number == "A1"
        assert await orders.count() == 1
        assert await orders.exists(number="A1")
        assert not await orders.exists(number="ZZ")
        assert await orders.count(state="open") == 1
        newest = await orders.find(state="open").newest().page(10)
        assert [row.number for row in newest] == ["A1"]
        await orders.add(RepoOrder(number="A2", amount=6))
        assert [row.number for row in await orders.find(state="open").newest().limit(1).all()] == ["A2"]
        assert [row.number for row in await orders.find().oldest().limit(5).all()] == ["A1", "A2"]
        saved = await orders.save(dataclasses.replace(first, amount=7))
        assert saved.amount == 7
        assert (await orders.get(first.id)).amount == 7
        await orders.remove(saved)
        with pytest.raises(NotFound):
            await orders.get(first.id)


async def test_add_all_is_all_or_nothing(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(RepoOrder)
        orders = Repo[RepoOrder]()
        orders.db = db
        with pytest.raises(VectorError):
            await orders.add_all([RepoOrder(number="B1", amount=1), RepoOrder(number="B1", amount=2)])
        assert await orders.count() == 0
        stored = await orders.add_all([RepoOrder(number="C1", amount=1), RepoOrder(number="C2", amount=2)])
        assert [row.number for row in stored] == ["C1", "C2"]


async def test_add_all_has_a_limit() -> None:
    rows = [RepoOrder(number=str(n), amount=n) for n in range(1001)]
    with pytest.raises(VectorError, match="Split the list"):
        await Repo[RepoOrder]().add_all(rows)


def test_misuse_is_refused_early() -> None:
    orders = Repo[RepoOrder]()
    with pytest.raises(TypeError, match="no field"):
        orders.find(nope=1)
    with pytest.raises(TypeError, match="do not filter by it"):
        Repo[RepoTicket]().find(tenant_id="blue")
    with pytest.raises(TypeError, match="model"):
        Repo[int]
    with pytest.raises(TypeError, match="already"):
        Repo[RepoOrder][RepoOrder]
    assert Repo[RepoOrder] is Repo[RepoOrder]


async def test_wrong_model_is_refused() -> None:
    with pytest.raises(TypeError, match="not str"):
        await Repo[RepoOrder]().add("not a row")


async def test_tenant_rows_stay_with_their_tenant(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(RepoTicket)
        tickets = TicketRepo()
        tickets.db = db
        with as_tenant("blue"):
            mine = await tickets.add(RepoTicket(tenant_id=None, title="printer"))
            assert await tickets.count() == 1
        with as_tenant("green"):
            with pytest.raises(NotFound):
                await tickets.get(mine.id)
            assert await tickets.count() == 0
            assert await tickets.titled("printer") == []
        with as_tenant("blue"):
            assert [row.title for row in await tickets.titled("printer")] == ["printer"]


async def test_tenant_rows_need_a_tenant(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(RepoTicket)
        tickets = TicketRepo()
        tickets.db = db
        with pytest.raises(Forbidden):
            await tickets.count()


async def test_custom_repo_is_injected_by_its_class(database) -> None:
    @unit(path="/shelf")
    class Shelf:
        tickets: TicketRepo
        orders: Repo[RepoOrder]

    graph = Graph([Shelf], [], config=Config({"database": database}))
    async with graph.running():
        shelf = graph.values[graph.units[Shelf]]
        assert isinstance(shelf.tickets, TicketRepo)
        assert isinstance(shelf.orders, Repo[RepoOrder])
        assert isinstance(shelf.orders.db, Db)
        assert shelf.orders.db is shelf.tickets.db


def test_custom_repo_cannot_replace_a_method() -> None:
    with pytest.raises(StartupError, match="replaces a method"):
        @repo
        class Bad(Repo[RepoOrder]):
            async def get(self, key):
                return None

    with pytest.raises(StartupError, match="must subclass"):
        repo(RepoOrder)
