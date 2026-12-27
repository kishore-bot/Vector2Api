"""The row rule `only` travels with a call to another service: the service sees
the rows that the route's permission gives the caller, and no other.

Needs SQLite, as `test_only.py`: VECTOR2_TEST_ONLY_DB are the `[db]` lines."""

import asyncio
import os
import shutil
import sys
import uuid
from pathlib import Path

import pytest

from test_services import Shop

DB = os.environ.get("VECTOR2_TEST_ONLY_DB")
if not DB:
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

FILES = {
    "features/payments/__init__.py": """
from vector2 import Feature
from features.payments.service import Listing

payments = Feature(Listing)
""",
    "features/payments/api.py": """
from typing import Protocol

from vector2 import command, contract, query


@contract
class Payments(Protocol):
    @query
    async def titles(self) -> list[str]: ...
    @command
    async def make(self, owner: str, title: str) -> None: ...
""",
    "features/payments/service.py": """
from vector2 import service

from only_data import Tasks
from features.payments.api import Payments


@service
class Listing(Payments):
    tasks: Tasks

    async def titles(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]

    async def make(self, owner: str, title: str) -> None:
        await self.tasks.create(owner, title)
""",
    "features/orders/unit.py": """
from vector2 import command, query, unit

from access import TaskCan
from features.payments.api import Payments


@unit(path="/orders")
class Orders:
    payments: Payments

    @command(path="/make/{owner}/{title}", allow=TaskCan.ALL)
    async def make(self, owner: str, title: str) -> int:
        await self.payments.make(owner, title)
        return 1

    @query(path="/mine", allow=TaskCan.MINE)
    async def mine(self) -> list[str]:
        return await self.payments.titles()

    @query(path="/all", allow=TaskCan.ALL)
    async def every(self) -> list[str]:
        return await self.payments.titles()
""",
    "access.py": """
from vector2 import Caller
from vector2.roles import Access, Can, rule

from only_data import Task


class TaskCan(Can):
    MINE = "tasks:mine"
    ALL = "tasks:all"


@rule(TaskCan.MINE)
class OwnTasks:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id


ACCESS = Access(rules=[OwnTasks])
""",
    "app.py": """
import os

from vector2 import App, Caller

from access import ACCESS
from features.orders import orders
from features.payments import payments

both = ("tasks:mine", "tasks:all")
tenant = os.environ["SHOP_TENANT"]
tokens = {name: Caller(tenant, name, both) for name in ("ann", "bob")}
app = App(orders, payments, provide=[ACCESS], tokens=tokens)

if __name__ == "__main__":
    app.run()
""",
}


@pytest.mark.parametrize("shape", ["modular", "services"])
async def test_the_row_rule_of_the_route_counts_in_the_other_service(tmp_path, shape, monkeypatch):
    monkeypatch.setenv("SHOP_TENANT", uuid.uuid4().hex)
    shop = Shop(tmp_path, shape)
    for name, text in FILES.items():
        (tmp_path / name).write_text(text, encoding="utf-8")
    shutil.copy(Path(__file__).with_name("only_data.py"), tmp_path)
    config = (tmp_path / "vector.toml").read_text()
    use = 'use = ["remote", ' if shape == "services" else "use = ["
    if shape == "services":
        config = config.replace('use = ["remote"]', 'use = ["remote", "db", "sqlite", "roles"]')
    else:
        config += '[modules]\nuse = ["db", "sqlite", "roles"]\n'
    (tmp_path / "vector.toml").write_text(config + f"[db]\n{DB}\n", encoding="utf-8")
    try:
        for name in ("payments", "orders") if shape == "services" else ("orders",):
            shop.start(name)
            await shop.ready(name)
        client = shop.client()
        ann, bob = client.bearer("ann"), client.bearer("bob")
        for owner in ("ann", "bob"):
            assert (await client.call("POST", f"/orders/make/{owner}/of-{owner}", headers=ann)).json == 1
        assert (await client.call("GET", "/orders/mine", headers=ann)).json == ["of-ann"]
        assert (await client.call("GET", "/orders/mine", headers=bob)).json == ["of-bob"]
        assert (await client.call("GET", "/orders/all", headers=bob)).json == ["of-ann", "of-bob"]
    finally:
        shop.stop()
