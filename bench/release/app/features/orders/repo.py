from vector2 import repo
from vector2.db import add, change, db, desc, find, get, group, page

from features.orders.dto import NewOrder, OrderOut, OrderPage
from features.orders.model import Order, PriorityStats


@repo
class OrderRepo:
    @db
    def add(self, owner: str, new: NewOrder) -> Order:
        return add(Order(owner=owner, customer=new.customer, total=new.total,
                         priority=new.priority, note=new.note))

    @db
    def one(self, id: int) -> OrderOut:
        return get(Order, id, into=OrderOut)

    @db
    def page(self, size: int, cursor: str | None) -> OrderPage:
        return page(Order, into=OrderPage, order=Order.id, size=size, cursor=cursor)

    @db
    def owned(self, owner: str, size: int, cursor: str | None) -> OrderPage:
        return page(Order, into=OrderPage, where=[Order.owner == owner], order=desc(Order.id),
                    size=size, cursor=cursor)

    @db
    def change(self, id: int, new: NewOrder) -> list[OrderOut]:
        change(Order, where=[Order.id == id], customer=new.customer, total=new.total,
               priority=new.priority, note=new.note)
        return find(Order, into=OrderOut, where=[Order.id == id], limit=1)

    @db
    def stats(self) -> list[PriorityStats]:
        return group(PriorityStats, of=Order, order=desc("priority"))
