"""An order service with two tenants.

Run it with a certificate, then call it over HTTP/3:

    python examples/orders.py cert.pem key.pem
    curl --http3-only --cacert cert.pem https://localhost:8443/orders \\
        -H "Authorization: Bearer demo" -H "Content-Type: application/json" \\
        -d '{"customer":"Ana","lines":[{"product":"tea","quantity":2,"price":"2.50"}]}'
"""

from dataclasses import dataclass
from datetime import UTC, datetime
from decimal import Decimal
from enum import StrEnum
from sys import argv
from typing import Annotated
from uuid import UUID, uuid4

from vector2 import (
    App,
    Caller,
    Conflict,
    Invalid,
    MaxLen,
    MinLen,
    NotFound,
    Range,
    command,
    query,
    unit,
)


class Status(StrEnum):
    OPEN = "open"
    PAID = "paid"
    CANCELLED = "cancelled"


@dataclass
class Line:
    product: Annotated[str, MinLen(1), MaxLen(50)]
    quantity: Annotated[int, Range(1, 100)]
    price: Decimal

    def __post_init__(self):
        if not 0 <= self.price <= 1_000_000:
            raise Invalid("a price must be between 0 and 1000000")


@dataclass
class NewOrder:
    customer: Annotated[str, MinLen(1), MaxLen(100)]
    lines: Annotated[list[Line], MinLen(1), MaxLen(20)]
    note: str | None = None


@dataclass
class Order:
    id: UUID
    customer: str
    lines: list[Line]
    note: str | None
    status: Status
    created: datetime
    total: Decimal


class Store:
    """One dict of orders per tenant."""

    def __init__(self):
        self._by_tenant: dict[str, dict[UUID, Order]] = {}

    def orders(self, tenant: str) -> dict[UUID, Order]:
        return self._by_tenant.setdefault(tenant, {})


@unit
class Orders:
    store: Store

    @query(path="/", allow="orders:read")
    def recent(
        self,
        caller: Caller,
        status: Status | None = None,
        limit: Annotated[int, Range(1, 100)] = 20,
    ) -> list[Order]:
        orders = [
            order
            for order in self.store.orders(caller.tenant).values()
            if status is None or order.status == status
        ]
        orders.sort(key=lambda order: order.created, reverse=True)
        return orders[:limit]

    @query(path="/{id}", allow="orders:read")
    def one(self, caller: Caller, id: UUID) -> Order:
        order = self.store.orders(caller.tenant).get(id)
        if order is None:
            raise NotFound(f"no such order: {id}")
        return order

    @command(path="/", allow="orders:create")
    def create(self, caller: Caller, new: NewOrder) -> Order:
        order = Order(
            id=uuid4(),
            customer=new.customer,
            lines=new.lines,
            note=new.note,
            status=Status.OPEN,
            created=datetime.now(UTC),
            total=sum((line.quantity * line.price for line in new.lines), Decimal(0)),
        )
        self.store.orders(caller.tenant)[order.id] = order
        return order

    @command(path="/{id}/cancel", allow="orders:cancel")
    def cancel(self, caller: Caller, id: UUID) -> Order:
        order = self.one(caller, id)
        if order.status is not Status.OPEN:
            raise Conflict(f"order {id} is not open")
        order.status = Status.CANCELLED
        return order


DEMO_PERMISSIONS = ("orders:read", "orders:create", "orders:cancel")
# vector: ignore[SEC002] because These are public credentials for a local development example.
app = App(
    Orders,
    provide=[Store()],
    tokens={"demo": Caller("demo", "one", DEMO_PERMISSIONS), "other": Caller("other", "two", DEMO_PERMISSIONS)},
)


if __name__ == "__main__":
    app.run(cert=argv[1], key=argv[2])
