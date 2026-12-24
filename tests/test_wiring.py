"""Mistakes in an application are found at startup and explained."""

from collections.abc import AsyncIterator
from typing import Annotated

import pytest

from vector2 import App, Caller, MaxLen, Range, StartupError, query, unit
from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.core.unit import kebab


class Store:
    pass


def plan(*units, provide=()):
    return compile_units(Graph(units, provide))


def broken(match, *units, provide=()):
    with pytest.raises(StartupError, match=match):
        plan(*units, provide=provide)


def test_paths_come_from_names():
    @unit
    class OrderItems:
        @query
        def most_recent(self) -> None: ...

        @query(path="/")
        def all(self) -> None: ...

        @query(path="/{id}/lines")
        def lines(self, id: int) -> None: ...

    @unit(path="/v1/orders")
    class Orders:
        @query(path="/")
        def all(self) -> None: ...

    paths = {o.name: o.path for o in plan(OrderItems, Orders)}
    assert paths == {
        "OrderItems.most_recent": "/order-items/most-recent",
        "OrderItems.all": "/order-items",
        "OrderItems.lines": "/order-items/{id}/lines",
        "Orders.all": "/v1/orders",
    }


@pytest.mark.parametrize(
    "name,expected",
    [("Orders", "orders"), ("HTTPLogs", "http-logs"), ("get_all", "get-all"), ("V2Api", "v2-api")],
)
def test_kebab(name, expected):
    assert kebab(name) == expected


def test_injection_by_type():
    class Special(Store):
        pass

    @unit
    class Stock:
        pass

    @unit
    class Orders:
        store: Store
        stock: Stock
        page_size: int = 20

        @query
        def get(self) -> None: ...

    special = Special()
    (operation,) = plan(Orders, Stock, provide=[special])
    orders = operation.call.__self__
    assert orders.store is special
    assert isinstance(orders.stock, Stock)
    assert orders.page_size == 20


def test_injection_mistakes():
    @unit
    class Orders:
        store: Store

    broken("Orders.store needs Store, but nothing provides it", Orders)
    broken("Store is provided more than once", Orders, provide=[Store(), Store()])
    broken("listed more than once", Orders, Orders)
    broken("Store is not a unit", Store)

    @unit
    class Optional:
        store: Store | None

    broken("must name a class", Optional)

    @unit
    class Arguments:
        def __init__(self, store): ...

    broken("units take no arguments", Arguments)


def test_cycles_show_the_path():
    @unit
    class A:
        pass

    @unit
    class B:
        a: A

    A.__annotations__ = {"b": B}
    broken("A -> B -> A", A, B)


def test_handler_mistakes():
    def one(match, fn):
        cls = unit(type("U", (), {"f": fn}))
        broken(match, cls)

    @query
    def untyped(self, x) -> None: ...

    @query
    def unsupported(self, x: dict) -> None: ...

    @query
    def keyword_only(self, *, x: int) -> None: ...

    @query(path="/{id}")
    def missing(self) -> None: ...

    @query(path="/{id}")
    def optional(self, id: int = 1) -> None: ...

    @query(path="x")
    def relative(self) -> None: ...

    @query(public=True)
    def public(self, caller: Caller) -> None: ...

    @query
    def default(self, n: Annotated[int, Range(1, 2)] = 3) -> None: ...

    @query
    def wrong_default(self, n: int = "1") -> None: ...

    @query
    def too_long(self, s: Annotated[str, MaxLen(2)] = "abc") -> None: ...

    @query
    def unknown(self, x: "Nope") -> None: ...  # noqa: F821

    @query
    async def yields(self) -> AsyncIterator[int]:
        yield 1

    one(r"U.f\(x\) needs a type", untyped)
    one("dict is not supported yet", unsupported)
    one("plain parameters", keyword_only)
    one("no such parameter", missing)
    one("cannot have a default", optional)
    one("must start with /", relative)
    one("no caller", public)
    for wrong in (default, wrong_default, too_long):
        one("breaks the parameter's own rules", wrong)
    one("cannot resolve a type", unknown)
    one("cannot yield", yields)


def test_two_handlers_cannot_share_a_path():
    @unit
    class Orders:
        @query(path="/{id}")
        def by_id(self, id: int) -> None: ...

        @query(path="/{name}")
        def by_name(self, name: str) -> None: ...

    broken("both serve GET", Orders)


def test_queries_are_closed_by_default():
    @unit
    class Orders:
        @query
        def get(self) -> None: ...

    with pytest.raises(StartupError, match="Orders.get needs a known caller"):
        App(Orders)
    App(Orders, tokens={"t": Caller("blue")})
