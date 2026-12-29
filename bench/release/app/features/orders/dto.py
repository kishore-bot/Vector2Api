from dataclasses import dataclass
from datetime import datetime
from typing import Annotated

from vector2 import MaxLen, MinLen, Range

Name = Annotated[str, MinLen(1), MaxLen(80)]


@dataclass
class NewOrder:
    customer: Name
    total: Annotated[int, Range(min=0, max=1_000_000)]
    priority: Annotated[int, Range(min=1, max=4)]
    note: Annotated[str, MaxLen(400)]


@dataclass
class OrderOut:
    id: int
    customer: str
    total: int
    priority: int
    note: str
    created: datetime


@dataclass
class OrderPage:
    items: list[OrderOut]
    next: str | None


@dataclass
class PriorityOut:
    priority: int
    orders: int
    amount: int
    highest: int


@dataclass
class SheetRow:
    sku: Name
    name: Name
    quantity: Annotated[int, Range(min=1, max=1000)]
    price: Annotated[int, Range(min=0, max=1_000_000)]


@dataclass
class Sheet:
    rows: Annotated[list[SheetRow], MinLen(1), MaxLen(2000)]


@dataclass
class PricedRow:
    sku: str
    name: str
    quantity: int
    price: int
    amount: int


@dataclass
class PricedSheet:
    rows: list[PricedRow]
    total: int
