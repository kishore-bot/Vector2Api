"""`together`: reads at the same time, one deadline, the first error cancels."""

import asyncio
from typing import Protocol

import pytest

from vector2 import App, Conflict, DeadlineExceeded, Feature, VectorError, command, contract, query, service, unit
from vector2 import scope, together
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

    @query(public=True)
    async def steps(self) -> list[int]:
        async with scope(seconds=5) as reads:
            one = reads.start(self.shop.stock.left(1))
            other = reads.start(self.shop.stock.left(10))
            two = reads.start(self.shop.stock.left(await one))
        return [one.result(), two.result(), other.result()]

    @command(public=True)
    async def write(self) -> str:
        async with scope() as reads:
            # The block itself may write; what is started may not.
            await self.shop.stock.take(1)
            left = reads.start(self.shop.stock.left(1))
        try:
            async with scope() as reads:
                reads.start(self.shop.stock.take(1))
        except VectorError as error:
            return f"{left.result()} {error}"
        return "taken"


def app() -> App:
    return App(Feature(StockService, name="stock"), Feature(Items, name="items"), config=TCP)


async def test_queries_of_a_contract_run_together_and_a_command_is_refused(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/items/both")).json == [2, 4]
        said = (await client.call("POST", "/items/buy")).json
        assert "together() and scope() take only reads" in said


async def test_steps_in_a_scope_and_only_the_block_writes(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/items/steps")).json == [2, 4, 20]
        said = (await client.call("POST", "/items/write")).json
        assert said.startswith("2 ") and "scope() take only reads" in said, said


async def test_a_scope_runs_side_by_side_and_leaves_nothing_behind():
    seen = []

    async def step(name: str, seconds: float) -> str:
        seen.append(f"{name} starts")
        try:
            await asyncio.sleep(seconds)
        finally:
            seen.append(f"{name} ends")
        return name

    async with scope() as reads:
        slow, quick = reads.start(step("slow", 0.1)), reads.start(step("quick", 0.01))
        assert await quick == "quick"
    assert slow.result() == "slow"
    assert seen == ["slow starts", "quick starts", "quick ends", "slow ends"]
    # After the block nothing can be started, and the call is not left open.
    with pytest.raises(RuntimeError):
        reads.start(step("late", 0))
    assert len(asyncio.all_tasks()) == 1


async def test_the_first_error_of_a_scope_is_raised_as_it_is():
    async def bad():
        raise Conflict("first")

    with pytest.raises(Conflict, match="first"):
        async with scope() as reads:
            reads.start(asyncio.sleep(5))
            reads.start(bad())
            await asyncio.sleep(5)
    # An error of the block cancels what was started.
    with pytest.raises(KeyError):
        async with scope() as reads:
            left = reads.start(asyncio.sleep(5))
            await asyncio.sleep(0)
            raise KeyError("block")
    assert left.cancelled()
    assert len(asyncio.all_tasks()) == 1


async def test_the_limits_of_a_scope():
    with pytest.raises(DeadlineExceeded, match="0.05s"):
        async with scope(seconds=0.05) as reads:
            reads.start(asyncio.sleep(5))
    with pytest.raises(DeadlineExceeded):
        async with scope(seconds=0.05):
            await asyncio.sleep(5)
    # A limit of somebody else stays what it is.
    with pytest.raises(TimeoutError):
        async with scope(seconds=5):
            async with asyncio.timeout(0.01):
                await asyncio.sleep(5)

    async def held():
        async with scope(seconds=5) as reads:
            reads.start(asyncio.sleep(5))

    task = asyncio.ensure_future(held())
    await asyncio.sleep(0.05)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
