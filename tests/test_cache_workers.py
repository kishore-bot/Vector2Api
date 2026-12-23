"""Measure the lifetime of a cached value across independent worker processes."""

import asyncio
import json
import sys
from time import perf_counter

from vector2 import Model, key
from vector2.config.settings import Config
from vector2.data.batch import handler
from vector2.data.db import open_db
from vector2.core.osfs import selector_loop_factory


class PriceRow(Model, table="cache_worker_prices"):
    id: int = key()
    amount: int


async def worker():
    config = Config({"database": json.loads(sys.stdin.readline())})
    async with open_db(config.database) as db:
        async def value():
            row, = await db.all(PriceRow, cache="750ms")
            return row.amount

        read = handler(value, "Products.read", None, True, False)
        for action in sys.stdin:
            if action.strip() == "write":
                await db.update(await db.get(PriceRow, 1), amount=20)
            print(await read(), flush=True)


async def start(database):
    child = await asyncio.create_subprocess_exec(
        sys.executable, __file__, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    child.stdin.write(json.dumps(database).encode() + b"\n")
    await child.stdin.drain()
    return child


async def act(child, action):
    child.stdin.write(action.encode() + b"\n")
    await child.stdin.drain()
    answer = await child.stdout.readline()
    assert answer, "The cache worker closed before answering."
    return int(answer)


async def test_other_worker_keeps_its_value_until_ttl(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(PriceRow)
        await db.add(PriceRow(amount=10))
    children = []
    try:
        children = [await start(database), await start(database)]
        first, second = children
        async with asyncio.timeout(10):
            assert await asyncio.gather(act(first, "read"), act(second, "read")) == [10, 10]
            started = perf_counter()
            assert await act(first, "write") == 20
            assert await act(second, "read") == 10
            while await act(second, "read") != 20:
                await asyncio.sleep(0.02)
            delay = perf_counter() - started
            print(f"other worker refreshed after {delay * 1000:.1f} ms with a 750 ms TTL")
            assert delay < 1.5
    finally:
        for child in children:
            child.stdin.close()
            try:
                async with asyncio.timeout(3):
                    assert await child.wait() == 0
            except TimeoutError:
                child.kill()
                await child.wait()
                raise


if __name__ == "__main__":
    asyncio.run(worker(), loop_factory=selector_loop_factory())
