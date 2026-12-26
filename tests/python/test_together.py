"""`together`: reads at the same time, one deadline, the first error cancels."""

import asyncio
from typing import Protocol

import pytest

from vector2 import App, Conflict, DeadlineExceeded, Feature, VectorError, command, contract, query, service, unit
from vector2 import together
from conftest import TCP


async def test_results_keep_the_order():
    async def after(seconds: float, value: int) -> int:
        await asyncio.sleep(seconds)
        return value

    assert await together(after(0.02, 1), after(0, 2)) == (1, 2)


async def test_the_first_error_cancels_the_rest_and_is_not_wrapped():
    cancelled = []

    async def slow():
        try:
            await asyncio.sleep(5)
        except asyncio.CancelledError:
            cancelled.append("slow")
            raise

    async def bad():
        raise Conflict("first")

    with pytest.raises(Conflict, match="first"):
        await together(slow(), bad())
    assert cancelled == ["slow"]


async def test_one_deadline_for_all():
    with pytest.raises(DeadlineExceeded):
        await together(asyncio.sleep(5), asyncio.sleep(5), seconds=0.05)


@contract
class Stock(Protocol):
    @query
    async def left(self, item: int) -> int: ...

    @command
    async def take(self, item: int) -> None: ...


@service
class StockService(Stock):
    async def left(self, item: int) -> int:
        return item * 2

    async def take(self, item: int) -> None:
        pass


@service
class Shop:
    stock: Stock


@unit
class Items:
    shop: Shop

    @query(public=True)
    async def both(self) -> list[int]:
        one, two = await together(self.shop.stock.left(1), self.shop.stock.left(2))
        return [one, two]

    @command(public=True)
    async def buy(self) -> str:
        try:
            await together(self.shop.stock.take(1))
        except VectorError as error:
            return str(error)
        return "taken"


def app() -> App:
    return App(Feature(StockService, name="stock"), Feature(Items, name="items"), config=TCP)


async def test_queries_of_a_contract_run_together_and_a_command_is_refused(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/items/both")).json == [2, 4]
        said = (await client.call("POST", "/items/buy")).json
        assert "together() takes reads" in said
