"""The smallest useful application: `vector2 dev` in this folder."""

from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Inject, MaxLen, NotFound, Range, command, provider, query, stream, unit


@dataclass
class NewOrder:
    item: Annotated[str, MaxLen(100)]
    amount: Annotated[int, Range(1, 100)] = 1


@dataclass
class Order:
    id: int
    item: str
    amount: int


@provider
class Store:
    """Keeps the orders in memory. Units that name it share one."""

    def __init__(self):
        self.orders: dict[int, Order] = {}

    def add(self, new: NewOrder) -> Order:
        order = Order(len(self.orders) + 1, new.item, new.amount)
        self.orders[order.id] = order
        return order


@unit(path="/")
class Health:
    @query(public=True, essential=True)
    def health(self) -> str:
        return "ok"


@unit
class Orders:
    store: Store

    @query(path="/{id}", public=True)
    async def get(self, id: int) -> Order:
        if order := self.store.orders.get(id):
            return order
        raise NotFound(f"there is no order {id}")

    @query(path="/", public=True)
    def all(self, store: Inject[Store], limit: Annotated[int, Range(1, 100)] = 20) -> list[Order]:
        return list(store.orders.values())[:limit]

    @command(path="/", public=True)
    async def add(self, new: NewOrder) -> Order:
        return self.store.add(new)

    @stream(public=True)
    async def watch(self) -> AsyncIterator[Order]:
        for order in self.store.orders.values():
            yield order


app = App(Health, Orders)
