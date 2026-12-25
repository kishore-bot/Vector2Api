"""The app that trains the engine of the Python wheel (train_engine_pgo.py). It has the usual
work of a real app: declared reads and writes, Python handlers, login, checked bodies and SQL."""

from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Caller, Db, Email, MaxLen, MinLen, Model, Range, command, query, unit

from bench_app import Bench, Item, Row  # the app of bench.py

READ, WRITE = "orders.read", "orders.write"


@unit(path="/bench/items")
class Rows:
    one = query(Item, public=True).get()
    create = query(Item, public=True).create(Item.name, Item.price)
    change = query(Item, public=True).update(Item.price)
    remove = query(Item, public=True).delete()


@dataclass
class NewOrder:
    email: Email
    note: Annotated[str, MinLen(1), MaxLen(200)]
    amounts: list[int]
    price: Annotated[int, Range(0, 1_000_000)] = 0


@dataclass
class Total:
    rows: int
    price: int


@unit(path="/bench/orders")
class Orders:
    db: Db

    listed = query(Item, path="/", allow=READ).newest().page(20).filter(Item.price)

    @query(path="/total", allow=READ)
    async def total(self) -> Total:
        [found] = await self.db.sql(t"SELECT count(*) AS rows, sum(price)::bigint AS price FROM items", Total)
        return found

    @query(path="/{id}", allow=READ, etag=True)
    async def one(self, id: int) -> Row:
        row = await self.db.get(Item, id)
        return Row(row.id, row.name, row.price)

    @command(path="/", allow=WRITE)
    async def add(self, caller: Caller, body: NewOrder) -> Row:
        row = await self.db.add(Item(name=body.note, price=body.price + sum(body.amounts)))
        row = await self.db.update(row, price=row.price + 1)
        return Row(row.id, row.name, row.price)


app = App(Bench, Rows, Orders, tokens={
    "training-writer": Caller("north", "ana", (READ, WRITE)),
    "training-reader": Caller("north", "vic", (READ,)),
})
