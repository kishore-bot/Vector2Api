"""Units see only each other's contract."""

import pytest

from vector2 import (
    App,
    BoundaryError,
    Inject,
    StartupError,
    command,
    contract,
    provider,
    query,
    unit,
)


@unit
class Stock:
    """How much there is of everything."""

    limit = 10

    def __init__(self):
        self.levels = {"pen": 5}

    @query(public=True)
    def level(self, product: str) -> int:
        return self.levels.get(product, 0)

    @contract
    async def reserve(self, product: str, count: int) -> int:
        self._take(product, count)
        return self.level(product)

    def _take(self, product, count):
        self.levels[product] -= count


def orders_with(**kwargs):
    """An `Orders` unit that uses `Stock`, as the app wired it."""
    seen = []

    @unit
    class Orders:
        stock: Stock

        @query(public=True)
        def get(self) -> None:
            seen.append(self)

    app = App(Orders, Stock, **kwargs)
    next(o for o in app._operations if o.name == "Orders.get").call()
    return seen[0]


async def test_the_contract_works_over_http(tls):
    @unit
    class Orders:
        stock: Stock

        @command(public=True)
        async def buy(self, product: str) -> list[int]:
            return [await self.stock.reserve(product, 2), self.stock.level(product)]

        @command(public=True)
        def steal(self) -> None:
            self.stock.levels.clear()

    async with App(Orders, Stock).serve(**tls.files) as server:

        async def post(path):
            process = await tls.start(server.port, path, "-X", "POST", "-w", "%{http_code}")
            return (await process.communicate())[0].decode()

        assert await post("/orders/buy?product=pen") == "[3,3]200"
        stolen = await post("/orders/steal")
        assert stolen.endswith("500") and "levels" not in stolen
        assert (await tls.get(server.port, "/stock/level?product=pen")).body == "3"
        assert (await tls.get(server.port, "/stock/reserve?product=pen&count=1")).status == 404


def test_everything_else_is_private():
    stock = orders_with().stock
    assert isinstance(stock, Stock)
    assert stock.level("pen") == 5
    assert repr(stock) == "<contract of Stock>"
    for name in ("levels", "_take", "limit", "nope"):
        with pytest.raises(BoundaryError, match=rf"Stock.{name} is private to Stock.*level, reserve"):
            getattr(stock, name)
        assert not hasattr(stock, name)
    for change in (
        lambda: setattr(stock, "level", None),
        lambda: setattr(stock, "new", 1),
        lambda: delattr(stock, "level"),
    ):
        with pytest.raises(BoundaryError):
            change()
    assert stock.level("pen") == 5


def test_a_unit_sees_all_of_itself():
    level = next(o for o in App(Stock)._operations if o.name == "Stock.level")
    assert type(level.call.__self__) is Stock
    assert level.call.__self__.levels == {"pen": 5}


def test_boundaries_hold_for_providers_and_parameters():
    class Report:
        stock: Stock

    class Copy:
        def __init__(self, stock):
            self.stock = stock

    @provider(scope="request")
    def copy(stock: Stock) -> Copy:
        return Copy(stock)

    seen = []

    @unit
    class Orders:
        report: Report

        @query(public=True)
        def get(self, stock: Inject[Stock], copy: Inject[Copy]) -> None:
            seen.extend([stock, copy.stock, self.report.stock])

    app = App(Orders, Stock, provide=[Report, copy])
    next(o for o in app._operations if o.name == "Orders.get").call()
    assert len(seen) == 3
    for stock in seen:
        assert not hasattr(stock, "levels")


def test_a_small_app_can_turn_boundaries_off():
    stock = orders_with(boundaries=False).stock
    assert type(stock) is Stock
    assert stock.levels == {"pen": 5}


def test_contracts_need_types():
    def broken(match, method):
        with pytest.raises(StartupError, match=match):
            App(unit(type("U", (), {"f": method})))

    @contract
    def no_type(self, x) -> int: ...

    @contract
    def no_return(self, x: int): ...

    broken(r"U.f\(x\) needs a type", no_type)
    broken("U.f needs a return type", no_return)
    for mark in (contract, query, command):
        broken("U.f: .* must be the top decorator", staticmethod(mark(lambda: None)))


def test_a_circle_of_units_shows_the_path():
    @unit
    class A:
        pass

    class Link:
        a: A

    @unit
    class B:
        link: Link

    A.__annotations__ = {"b": B}
    with pytest.raises(StartupError, match="in a circle: Link -> A -> B -> Link"):
        App(A, B, provide=[Link])
