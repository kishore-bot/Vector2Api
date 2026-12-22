"""Run explicitly on each revision with python -m pytest -qs tests/bench_batch.py."""

from statistics import median, quantiles
from time import perf_counter_ns
from typing import Annotated

from vector2 import App, Db, Model, Ref, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db


class Customer(Model):
    id: int = key()
    number: int


class Order(Model):
    id: int = key()
    customer_id: Annotated[int, Ref(Customer)]


@unit
class Orders:
    db: Db

    @query(public=True)
    async def recent(self) -> list[int]:
        # Measure inside the handler so client startup and TLS do not mask the loop.
        start = perf_counter_ns()
        orders = await self.db.all(query(Order).newest().limit(100))
        numbers = []
        for order in orders:
            customer = await self.db.get(Customer, order.customer_id)
            numbers.append(customer.number)
        return [perf_counter_ns() - start, *numbers]


async def test_sequential_loop(database, tls):
    config = {"database": database}
    async with open_db(Config(config).database) as db:
        await db.create_tables(Customer, Order)
        await db.sql(t"INSERT INTO customers (id, number) SELECT n, n * 7 FROM generate_series(1, 100) AS n")
        await db.sql(t"INSERT INTO orders (id, customer_id) SELECT n, n FROM generate_series(1, 100) AS n")

    samples = []
    expected = [n * 7 for n in range(100, 0, -1)]
    async with App(Orders, config=config).serve(**tls.files) as server:
        for trial in range(55):
            reply = await tls.get(server.port, "/orders/recent")
            assert reply.status == 200, reply.body
            elapsed, *numbers = reply.json
            assert numbers == expected
            if trial >= 5:
                samples.append(elapsed / 1_000_000)
    p95 = quantiles(samples, n=100, method="inclusive")[94]
    print(f"100 orders, 5 warmups, 50 sequential requests: handler median {median(samples):.3f} ms, p95 {p95:.3f} ms")
