"""Models and argument classes for the db tests. Field order is the order of the
catalog: Task has id 0, project_id 1, title 2, status 3, position 4, due_on 5,
created 6, row_version 7, tenant_id 8."""

from dataclasses import dataclass
from datetime import date, datetime
from decimal import Decimal
from typing import Annotated

from vector2.db import CountRows, Index, Model, Ref, Sum, key, now, version


class Customer(Model, tenant=True):
    id: int = key()
    name: str
    tenant_id: str


class Project(Model, tenant=True):
    id: int = key()
    archived: bool = False
    name: Annotated[str, Index()]
    tenant_id: str


class Task(Model, tenant=True, index=[("project_id", "position")]):
    id: int = key()
    project_id: Annotated[int, Ref(Project)]
    title: str
    status: str = "open"
    position: int = 0
    due_on: date | None = None
    created: datetime = now()
    row_version: int = version()
    tenant_id: str


class Order(Model, tenant=True):
    id: int = key()
    customer_id: Annotated[int, Ref(Customer)]
    paid: bool = False
    total: Decimal = Decimal(0)
    tenant_id: str


@dataclass(frozen=True, slots=True)
class NewTask:
    project_id: int
    title: str


@dataclass(frozen=True, slots=True)
class Stats:
    total: int
    late: int


@dataclass(frozen=True, slots=True)
class ByCustomer:
    customer_id: int
    orders: Annotated[int, CountRows()]
    total: Annotated[Decimal, Sum(Order.total)]


TASK_FIELDS = (
    ("id", 0), ("project_id", 1), ("title", 2), ("status", 3), ("position", 4), ("due_on", 5),
    ("created", 6), ("row_version", 7), ("tenant_id", 8),
)
