from dataclasses import dataclass
from datetime import datetime
from typing import Annotated

from vector2.db import CountRows, Index, Max, Model, Sum, key, now


class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str
    owner: Annotated[str, Index()]
    customer: Annotated[str, Index()]
    total: int
    priority: Annotated[int, Index()]
    note: str
    created: datetime = now()


@dataclass
class PriorityStats:
    """One row for each priority: what `stats` groups."""

    priority: int
    orders: Annotated[int, CountRows()]
    amount: Annotated[int, Sum(Order.total)]
    highest: Annotated[int, Max(Order.total)]
