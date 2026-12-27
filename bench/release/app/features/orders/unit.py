from collections.abc import AsyncIterator
from typing import Annotated

from vector2 import Caller, Created, Range, command, query, stream, unit

from features.orders.dto import NewOrder, OrderOut, OrderPage, PricedSheet, PriorityOut, Sheet
from features.orders.errors import OrderNotFound
from features.orders.service import OrderService

Size = Annotated[int, Range(min=1, max=200)]


@unit
class Orders:
    service: OrderService

    @command(path="/", allow="orders:write", success=Created("/orders/{id}"))
    async def add(self, caller: Caller, new: NewOrder) -> OrderOut:
        return await self.service.add(caller, new)

    @query(path="/", allow="orders:read")
    async def page(self, size: Size = 20, cursor: str | None = None) -> OrderPage:
        return await self.service.page(size, cursor)

    @query(path="/mine", allow="orders:read")
    async def mine(self, caller: Caller, size: Size = 20, cursor: str | None = None) -> OrderPage:
        return await self.service.mine(caller, size, cursor)

    @query(path="/stats", allow="orders:read")
    async def stats(self) -> list[PriorityOut]:
        return await self.service.stats()

    @command(path="/sheet", allow="orders:write")
    async def sheet(self, sheet: Sheet) -> PricedSheet:
        return self.service.priced(sheet)

    @stream(path="/export", allow="orders:read")
    async def export(self, rows: Size = 50) -> AsyncIterator[OrderOut]:
        for order in (await self.service.page(rows, None)).items:
            yield order

    # Only hands on: the engine answers it without Python.
    @query(path="/{id}", allow="orders:read")
    async def one(self, id: int) -> OrderOut:
        return await self.service.one(id)

    @command(path="/{id}", method="PUT", allow="orders:write", errors=[OrderNotFound])
    async def change(self, id: int, new: NewOrder) -> OrderOut:
        return await self.service.change(id, new)
