"""A small shop for the tests of what a coding agent sees."""

from pathlib import Path

FILES = {
    "app.py": """\
from features.orders.unit import Orders
from features.payments.unit import Payments
from vector2 import App

app = App(Orders, Payments)
""",
    "features/orders/__init__.py": "from features.orders.unit import Orders\n",
    "features/orders/models.py": '''\
from decimal import Decimal

from vector2 import Model, key


class Order(Model, tenant=True):
    """An order of a customer."""

    id: int = key()
    tenant_id: str
    total: Decimal
''',
    "features/orders/schemas.py": """\
from dataclasses import dataclass


@dataclass
class NewOrder:
    total: str = "private-default"
""",
    "features/orders/unit.py": '''\
from decimal import Decimal

from features.orders.models import Order
from features.orders.schemas import NewOrder
from vector2 import Db, command, query, unit


@unit
class Orders:
    db: Db

    @command(allow="orders:write")
    async def place(self, body: NewOrder) -> Order:
        """Stores a new order."""
        return await self.db.add(Order(total=round_up(Decimal(body.total))))

    @query(path="/{id}", allow="orders:read")
    async def show(self, id: int) -> Order:
        return await self.db.get(Order, id)


def round_up(amount: Decimal) -> Decimal:
    """Rounds money to full cents."""
    return amount.quantize(Decimal("0.01"))
''',
    "features/payments/__init__.py": "",
    "features/payments/unit.py": '''\
from features.orders.unit import Orders
from vector2 import command, job, unit


@unit
class Payments:
    orders: Orders

    @command(allow="payments:write")
    async def charge(self, id: int) -> None:
        """Takes the money for an order from the card."""
        order = await self.orders.show(id)
        self.log(order.total)

    @job
    async def settle(self) -> None:
        await self.charge(1)

    def log(self, amount: object) -> None:
        print(amount)
''',
    "tests/test_orders.py": """\
from app import app
from vector2.testing import TestApp


async def test_place() -> None:
    async with TestApp(app) as client:
        assert await client.call("Orders.place", {"total": "1"})
""",
}


def make(folder: Path) -> Path:
    for name, text in FILES.items():
        file = folder / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8", newline="\n")
    return folder


def edit(folder: Path, name: str, old: str, new: str) -> None:
    file = folder / name
    text = file.read_text(encoding="utf-8")
    assert old in text
    file.write_text(text.replace(old, new), encoding="utf-8", newline="\n")
