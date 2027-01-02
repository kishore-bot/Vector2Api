"""Contracts: what one feature offers to another. Each test builds its features
as packages of their own, so one test does not see the services of another."""

import sys
import importlib.abc
import importlib.util
import types

import pytest

from vector2 import App, StartupError
from conftest import TCP


class Text(importlib.abc.InspectLoader):
    def __init__(self, source: str) -> None:
        self.source = source

    def get_source(self, fullname: str) -> str:
        return self.source


def module(monkeypatch, name: str, source: str) -> types.ModuleType:
    """A module of this name, as if it were a file of the app."""
    # With a loader, as a module from a file has: Python calls it deprecated to read
    # the lines of a traceback in a module that has none.
    made = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, Text(source)))
    monkeypatch.setitem(sys.modules, name, made)
    exec(compile(source, f"{name}.py", "exec"), made.__dict__)
    return made


API = """
from dataclasses import dataclass
from typing import Protocol
from vector2 import command, contract, query

@dataclass
class Price:
    cents: int
    notes: list[str]

@contract
class Payments(Protocol):
    @query
    async def price(self, order: int) -> Price: ...
    @command
    async def change(self, price: Price) -> None: ...
"""

SERVICE = """
from vector2 import Feature, service
from shop.payments.api import Payments, Price

kept = Price(5, [])

@service
class PaymentService(Payments):
    async def price(self, order: int) -> Price:
        return kept

    async def change(self, price: Price) -> None:
        price.notes.append("seen")

made = Feature(PaymentService)
"""

ORDERS = """
from vector2 import Feature, command, on_start, query, unit
from shop.payments.api import Payments, Price

at_start = []

@unit
class Orders:
    payments: Payments

    @on_start
    async def warm(self):
        at_start.append((await self.payments.price(0)).cents)

    @query(public=True)
    async def price(self) -> int:
        first = await self.payments.price(1)
        first.cents += 1
        return (await self.payments.price(1)).cents

    @command(path="/notes", public=True)
    async def notes(self) -> int:
        price = Price(1, [])
        await self.payments.change(price=price)
        return len(price.notes)

    @query(public=True)
    async def wrong(self) -> int:
        return (await self.payments.price("one")).cents

made = Feature(Orders)
"""


def shop(monkeypatch, service: str = SERVICE, orders: str = ORDERS):
    api = module(monkeypatch, "shop.payments.api", API)
    payments = module(monkeypatch, "shop.payments", service)
    return api, payments, module(monkeypatch, "shop.orders", orders)


async def test_a_call_through_a_contract_passes_values_not_objects(serving, monkeypatch):
    _, payments, orders = shop(monkeypatch)
    app = App(orders.made, payments.made, config=TCP)
    async with serving(app) as (client, _):
        assert orders.at_start == [5]
        # In dev both sides have a copy, so neither change is seen.
        assert (await client.call("GET", "/orders/price")).text == "5"
        assert (await client.call("POST", "/orders/notes")).text == "0"
        # A value of the wrong type is told before the service runs.
        assert (await client.call("GET", "/orders/wrong")).status == 500


async def test_a_replacement_that_only_extends_the_contract(serving, monkeypatch):
    api, payments, orders = shop(monkeypatch)

    class FakePayments(api.Payments):
        async def price(self, order: int) -> api.Price:
            return api.Price(7, [])

        async def change(self, price: api.Price) -> None:
            pass

    for fake in (FakePayments, FakePayments()):
        app = App(orders.made, payments.made, replace=[fake], config=TCP)
        async with serving(app) as (client, _):
            assert (await client.call("GET", "/orders/price")).text == "7"


ASK = """
from vector2 import Inject, query, unit
from shop.payments.api import Payments

@unit
class Asks:
    @query(public=True)
    async def other(self, payments: Inject[Payments]) -> str:
        answered = []
        for act in (lambda: payments.kept, lambda: setattr(payments, "x", 1), lambda: delattr(payments, "price")):
            try:
                act()
            except AttributeError as error:
                answered.append(str(error))
        return "|".join(answered)
"""


async def test_the_object_has_the_methods_of_the_contract_and_nothing_else(serving, monkeypatch):
    _, payments, _ = shop(monkeypatch)
    asks = module(monkeypatch, "shop.asks", ASK)
    async with serving(App(asks.Asks, payments.made, config=TCP)) as (client, _):
        said = (await client.call("GET", "/asks/other")).json.split("|")
    assert len(said) == 3
    assert all("It offers: change, price." in line for line in said)


@pytest.mark.parametrize("source, words", [
    ("class Plain: pass\ncontract(Plain)", "goes on a Protocol class"),
    ("@contract\nclass Empty(Protocol): pass", "needs a method"),
    ("@contract\nclass A(Protocol):\n    async def a(self) -> int: ...", "@query or @command"),
    ("@contract\nclass A(Protocol):\n    @query\n    def a(self) -> int: ...", "only `async def`"),
    ("@contract\nclass A(Protocol):\n    @query(public=True)\n    async def a(self) -> int: ...", "without options"),
    ("@contract\nclass A(Protocol):\n    @command(method='PUT')\n    async def a(self) -> int: ...", "without options"),
    ("@contract\nclass A(Protocol):\n    @query\n    async def a(self, *args) -> int: ...", "plain parameters"),
    *(("@contract\nclass A(Protocol):\n    @" + mark + "\n    async def a(self) -> int: ...", "without options") for mark in (
        "query(fresh='5m')", "command(fresh='5m')", "query(success=Ok())", "command(success=Created('/a'))",
        "query(errors=[NotFound])", "query(errors=(NotFound,))", "query(answer=Plain)")),
])
def test_a_wrong_contract_is_refused_where_it_is_written(monkeypatch, source, words):
    head = "from typing import Protocol\nfrom vector2 import Created, NotFound, Ok, Plain, command, contract, query\n"
    with pytest.raises(StartupError, match=words.replace("*", r"\*")):
        module(monkeypatch, "shop.wrong", head + source)


@pytest.mark.parametrize("change, words", [
    (("async def change(self, price: Price) -> None:", "async def other(self) -> None:"), "does not write change"),
    (("async def price(self, order: int)", "def price(self, order: int)"), "write it the same way"),
    (("price(self, order: int)", "price(self, number: int)"), "is not as Payments.price says"),
    (("price(self, order: int)", "price(self, order: int = 1)"), "is not as Payments.price says"),
    (("price(self, order: int)", "price(self, order: str)"), "is not as Payments.price says"),
])
def test_a_service_writes_the_contract_the_same_way(monkeypatch, change, words):
    with pytest.raises(StartupError, match=words):
        _, payments, orders = shop(monkeypatch, service=SERVICE.replace(*change))
        App(orders.made, payments.made, config=TCP)


def test_two_services_of_one_contract_are_refused(monkeypatch):
    second = SERVICE + "\n@service\nclass Second(PaymentService):\n    pass\n"
    _, payments, orders = shop(monkeypatch, service=second)
    with pytest.raises(StartupError, match="two services give the contract Payments"):
        App(orders.made, payments.made, config=TCP)


def test_no_service_says_where_to_list_one(monkeypatch):
    _, _, orders = shop(monkeypatch, service="made = None")
    with pytest.raises(StartupError, match="List the service in the Feature"):
        App(orders.made, config=TCP)


def test_the_own_contract_is_refused(monkeypatch):
    own = SERVICE + """
from vector2 import unit

@unit
class Pay:
    payments: Payments

both = Feature(PaymentService, Pay)
"""
    _, payments, _ = shop(monkeypatch, service=own.replace("made = Feature(PaymentService)\n", ""))
    with pytest.raises(StartupError, match="its own feature payments"):
        App(payments.both, config=TCP)


def test_the_class_of_another_feature_needs_a_monolith(monkeypatch):
    direct = """
from vector2 import Feature, unit
from shop.payments import PaymentService

@unit
class Orders:
    payments: PaymentService

made = Feature(Orders)
"""
    _, payments, orders = shop(monkeypatch, orders=direct)
    with pytest.raises(StartupError, match="Ask for Payments"):
        App(orders.made, payments.made, config=TCP)
    App(orders.made, payments.made, config=TCP + '[shape]\nkind = "monolith"\n')


def test_features_in_a_circle_are_refused_with_the_path(monkeypatch):
    back = """
from typing import Protocol
from vector2 import Feature, contract, query, service

@contract
class Orders(Protocol):
    @query
    async def count(self) -> int: ...

@service
class OrderService(Orders):
    async def count(self) -> int:
        return 1

made = Feature(OrderService)
"""
    api = module(monkeypatch, "shop.payments.api", API)
    orders = module(monkeypatch, "shop.orders", back)
    again = SERVICE.replace("class PaymentService(Payments):", "class PaymentService(Payments):\n    orders: Orders")
    payments = module(monkeypatch, "shop.payments", "from shop.orders import Orders\n" + again)
    asks = module(monkeypatch, "shop.orders.unit", """
from vector2 import Inject, query, unit
from shop.payments.api import Payments

@unit
class Ask:
    @query(public=True)
    async def price(self, payments: Inject[Payments]) -> int:
        return 1
""")
    with pytest.raises(StartupError, match="in a circle: orders -> payments -> orders|payments -> orders -> payments"):
        App(asks.Ask, orders.made, payments.made, config=TCP)


def test_a_repo_cannot_give_a_contract(monkeypatch):
    repo = SERVICE.replace("@service", "@repo").replace("import Feature, service", "import Feature, repo")
    repo = repo.replace("made = Feature(PaymentService)", "")
    repo += "\nfrom vector2 import service\n\n@service\nclass Other:\n    pass\n\nmade = Feature(Other)\n"
    _, payments, orders = shop(monkeypatch, service=repo)
    with pytest.raises(StartupError, match="only a @service gives one"):
        App(orders.made, payments.made, config=TCP)


@pytest.mark.parametrize("kind", ["Secret", "dict", "object"])
def test_a_type_that_cannot_travel_is_refused_at_the_start(monkeypatch, kind):
    api = API.replace("async def price(self, order: int)", f"async def price(self, order: {kind})")
    api = api.replace("from vector2 import ", "from vector2 import Secret, ")
    monkeypatch.setitem(globals(), "API", api)
    service = SERVICE.replace("price(self, order: int)", f"price(self, order: {kind})")
    service = service.replace("import Feature, service", "import Feature, Secret, service")
    _, payments, orders = shop(monkeypatch, service=service)
    with pytest.raises(StartupError, match="supported|cannot travel|can be anything"):
        App(orders.made, payments.made, config=TCP)


async def test_a_replaced_service_is_never_made(serving, monkeypatch):
    real = SERVICE.replace(
        "class PaymentService(Payments):",
        "class PaymentService(Payments):\n    made = []\n\n    def __init__(self):\n        self.made.append(1)\n",
    )
    api, payments, orders = shop(monkeypatch, service=real)

    class Fake(api.Payments):
        async def price(self, order: int) -> api.Price:
            return api.Price(7, [])

        async def change(self, price: api.Price) -> None:
            pass

    async with serving(App(orders.made, payments.made, replace=[Fake], config=TCP)):
        assert payments.PaymentService.made == []


def test_a_contract_that_extends_a_contract(monkeypatch):
    head = "from typing import Protocol\nfrom vector2 import contract, query\n"
    body = """
@contract
class A(Protocol):
    @query
    async def a(self) -> int: ...

@contract
class B(A, Protocol):
    @query
    async def b(self) -> int: ...
"""
    module(monkeypatch, "shop.both", head + body)


async def test_one_service_asked_by_class_and_by_contract_is_made_once(serving, monkeypatch):
    counted = SERVICE.replace(
        "class PaymentService(Payments):",
        "class PaymentService(Payments):\n    made = []\n\n    def __init__(self):\n        self.made.append(1)\n",
    ) + """
from vector2 import unit

@unit
class Pay:
    service: PaymentService

both = Feature(PaymentService, Pay)
"""
    counted = counted.replace("made = Feature(PaymentService)\n", "")
    _, payments, orders = shop(monkeypatch, service=counted)
    async with serving(App(orders.made, payments.both, config=TCP)):
        assert payments.PaymentService.made == [1]
