"""The order routes. Each route sees only the caller's tenant."""

from vector2 import Conflict, Db, command, query, unit

from features.orders.models import Order
from features.orders.schemas import EditDraft, NewOrder
from features.stock.unit import Stock


@unit
class Orders:
    db: Db
    stock: Stock  # Stock's contract only, no other part of it

    # Declared routes: the engine answers them, Python runs no code for them.
    recent = query(Order, allow="shop.read").where(Order.state == "placed").newest().page(20, most=100)
    one = query(Order, allow="shop.read").get()
    draft = query(Order, allow="shop.write").create(Order.product, Order.quantity)
    move = query(Order, allow="shop.write").update(Order.state)
    drop = query(Order, allow="shop.write").where(Order.state == "draft").delete()

    @command(path="/place", allow="shop.write")  # Python: it reserves stock first
    async def place(self, new: NewOrder) -> Order:
        await self.stock.reserve(new.product, new.quantity)
        return await self.db.add(Order.of(new, state="placed"))

    @command(method="PATCH", path="/{id}/draft", allow="shop.write")
    async def edit(self, id: int, patch: EditDraft) -> Order:
        row = await self.db.get(Order, id, lock=True)
        if row.state != "draft":
            raise Conflict("Only draft orders can be edited.")
        fields = {name: value for name, value in (("product", patch.product), ("quantity", patch.quantity))
                  if value is not None}
        return await self.db.update(row, **fields) if fields else row
