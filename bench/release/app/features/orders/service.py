from vector2 import Caller, service

from features.orders.dto import (NewOrder, OrderOut, OrderPage, PricedRow, PricedSheet,
                                 PriorityOut, Sheet)
from features.orders.errors import OrderNotFound
from features.orders.model import Order
from features.orders.repo import OrderRepo


@service
class OrderService:
    repo: OrderRepo

    async def add(self, caller: Caller, new: NewOrder) -> Order:
        return await self.repo.add(caller.user_id, new)

    async def one(self, id: int) -> OrderOut:
        return await self.repo.one(id)

    async def page(self, size: int, cursor: str | None) -> OrderPage:
        found = await self.repo.page(size, cursor)
        found.items.sort(key=lambda order: (order.priority, order.id))
        return found

    async def mine(self, caller: Caller, size: int, cursor: str | None) -> OrderPage:
        return await self.repo.owned(caller.user_id, size, cursor)

    async def change(self, id: int, new: NewOrder) -> OrderOut:
        rows = await self.repo.change(id, new)
        if not rows:
            raise OrderNotFound(f"there is no order {id}")
        return rows[0]

    async def stats(self) -> list[PriorityOut]:
        return [PriorityOut(one.priority, one.orders, one.amount, one.highest)
                for one in await self.repo.stats()]

    def priced(self, sheet: Sheet) -> PricedSheet:
        rows = [PricedRow(one.sku, one.name, one.quantity, one.price, one.quantity * one.price)
                for one in sheet.rows]
        return PricedSheet(rows, sum(one.amount for one in rows))
