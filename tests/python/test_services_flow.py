"""`Flow[T]` across services, and who may ask for it. The same feature code runs
in `modular`, so both shapes must answer the same, except where a test is about
the line between the services."""

import asyncio
import contextlib
import os
from pathlib import Path

import pytest

from test_services import SHAPES, Shop

FILES = {
    "features/payments/__init__.py": """
from vector2 import Feature
from features.payments.service import PaymentService

payments = Feature(PaymentService)
""",
    "features/payments/api.py": """
from dataclasses import dataclass
from typing import Protocol

from vector2 import Flow, command, contract, event, query
from vector2.errors import Conflict


class Refused(Conflict):
    code = "E_REFUSED"


@event(keep=100)
@dataclass
class Paid:
    order: int
    text: str = ""


@contract
class Payments(Protocol):
    @command
    async def pay(self, order: int, size: int = 0) -> None: ...
    @query
    async def paid(self) -> Flow[Paid]: ...
    @query
    async def refused(self) -> Flow[Paid]: ...
""",
    "features/payments/service.py": """
from vector2 import Flow, Send, service

from features.payments.api import Paid, Payments, Refused


@service
class PaymentService(Payments):
    events: Flow[Paid]
    send: Send[Paid]

    async def pay(self, order: int, size: int = 0) -> None:
        await self.send(Paid(order, "x" * size))

    async def paid(self) -> Flow[Paid]:
        return self.events

    async def refused(self) -> Flow[Paid]:
        raise Refused("not this one")
""",
    "features/orders/unit.py": """
from vector2 import Flow, command, query, stream, unit
from vector2.errors import VectorError

from features.payments.api import Paid, Payments


@unit(path="/orders")
class Orders:
    payments: Payments

    @command(path="/pay/{order}", allow="orders:read")
    async def pay(self, order: int) -> None:
        await self.payments.pay(order)

    @query(path="/first/{count}", allow="orders:read")
    async def first(self, count: int) -> str:
        seen = []
        try:
            async for paid in await self.payments.paid():
                seen.append(str(paid.order))
                if len(seen) == count:
                    break
        except VectorError as error:
            seen.append(error.code)
        return " ".join(seen)

    @query(path="/two", allow="orders:read")
    async def two(self) -> str:
        first = await self.payments.paid()
        await anext(first)
        second = await self.payments.paid()
        try:
            await anext(second)
        except VectorError as error:
            return error.code
        return "both"

    @query(path="/slow", allow="orders:read")
    async def slow(self) -> str:
        # More than the window of a flow, and nobody reads the first one.
        await self.payments.paid()
        for order in range(40):
            await self.payments.pay(order, 4000)
        second = await self.payments.paid()
        return f"{(await anext(second)).order}"

    @query(path="/refused", allow="orders:read")
    async def refused(self) -> str:
        try:
            async for _ in await self.payments.refused():
                pass
        except VectorError as error:
            return f"{type(error).__name__} {error}"
        return "no error"

    @stream(path="/live", allow="orders:read")
    async def live(self) -> Flow[Paid]:
        return await self.payments.paid()
""",
    "app.py": """
from vector2 import App, Caller
from features.orders import orders
from features.payments import payments

app = App(orders, payments, tokens={
    "ann": Caller("acme", "ann", ("orders:read",)),
    "none": Caller("acme", "bob", ()),
    "other": Caller("globex", "eve", ("orders:read",)),
})

if __name__ == "__main__":
    app.run()
""",
}

SETTINGS = "max_flows = 1\nflow_idle = 1\n"
ANN = {"authorization": "Bearer ann"}


@contextlib.asynccontextmanager
async def running(folder: Path, shape: str, settings: str = SETTINGS):
    shop = Shop(folder, shape)
    for name, text in FILES.items():
        (folder / name).write_text(text, encoding="utf-8")
    config = folder / "vector.toml"
    more = "[limits]\nrequest_deadline = 3\n"
    if shape == "services":
        more += f"[remote]\n{settings}"
    config.write_text(config.read_text() + more, encoding="utf-8")
    try:
        for name in ("payments", "orders") if shape == "services" else ("orders",):
            shop.start(name)
            await shop.ready(name)
        yield shop
    finally:
        shop.stop()


async def get(shop, path, headers=ANN):
    return await shop.client().call("GET", path, headers=headers)


async def pay(shop, *orders, headers=ANN):
    for order in orders:
        assert (await shop.client().call("POST", f"/orders/pay/{order}", headers=headers)).status == 200


def assert_late(reply):
    """No item before the deadline: the flow says so, or the request ends with it."""
    assert reply.status == 504 or reply.json == "E_DEADLINE", reply.text


@SHAPES
async def test_the_items_arrive_in_order(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        await pay(shop, 1, 2, 3)
        assert (await get(shop, "/orders/first/3")).json == "1 2 3"


@SHAPES
async def test_who_may_ask(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        await pay(shop, 1)
        assert (await get(shop, "/orders/first/1", {})).status == 401
        assert (await get(shop, "/orders/first/1", {"authorization": "Bearer wrong"})).status == 401
        assert (await get(shop, "/orders/first/1", {"authorization": "Bearer none"})).status == 403
        # Another tenant gets none of these items: the flow is silent for it.
        assert_late(await get(shop, "/orders/first/1", {"authorization": "Bearer other"}))


async def test_the_deadline_holds_for_the_first_item(tmp_path):
    async with running(tmp_path, "services", "flow_idle = 60\n") as shop:
        assert_late(await get(shop, "/orders/first/1"))


async def test_a_silent_flow_is_no_end(tmp_path):
    async with running(tmp_path, "services") as shop:
        await pay(shop, 1)
        assert (await get(shop, "/orders/first/2")).json == "1 E_DEADLINE"


async def test_a_cut_flow_is_no_end(tmp_path):
    async with running(tmp_path, "services", "flow_idle = 60\n") as shop:
        await pay(shop, 1)
        waiting = asyncio.create_task(get(shop, "/orders/first/2"))
        await asyncio.sleep(0.5)
        shop.running["payments"].kill()
        assert (await waiting).json == "1 E_UNAVAILABLE"


@pytest.mark.skipif(os.name == "nt", reason="needs SIGTERM")
async def test_a_stop_of_the_giver_is_an_error_and_not_the_end(tmp_path):
    async with running(tmp_path, "services", "flow_idle = 60\n") as shop:
        await pay(shop, 1)
        waiting = asyncio.create_task(get(shop, "/orders/first/2"))
        await asyncio.sleep(0.5)
        shop.running["payments"].terminate()
        assert (await waiting).json == "1 E_UNAVAILABLE"


async def test_a_reader_that_leaves_gives_its_place_back(tmp_path):
    async with running(tmp_path, "services") as shop:
        await pay(shop, 1)
        for _ in range(3):
            assert (await get(shop, "/orders/first/1")).json == "1"
            await asyncio.sleep(0.2)


async def test_each_peer_has_a_limit_of_open_flows(tmp_path):
    async with running(tmp_path, "services") as shop:
        await pay(shop, 1)
        assert (await get(shop, "/orders/two")).json == "E_UNAVAILABLE"


async def test_a_reader_that_takes_nothing_does_not_stop_calls(tmp_path):
    async with running(tmp_path, "services", "max_flows = 2\nflow_idle = 60\n") as shop:
        assert (await get(shop, "/orders/slow")).json == "0"


@SHAPES
async def test_a_refusal_keeps_its_class(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        assert (await get(shop, "/orders/refused")).json == "Refused not this one"


@SHAPES
async def test_a_stream_passes_the_flow_on(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        await pay(shop, 7)

        def first_line():
            connection = shop.client().open("GET", "/orders/live", headers=ANN)
            try:
                return connection.getresponse().readline()
            finally:
                connection.close()

        assert await asyncio.to_thread(first_line) == b'{"order":7,"text":""}\n'


# The lines of a database and of a broker, such as "[db]\n...\n[nats]\n...".
BROKER = os.environ.get("VECTOR2_TEST_SERVICES_BROKER")


def change(folder: Path, name: str, old: str, new: str) -> None:
    text = (folder / name).read_text(encoding="utf-8")
    assert old in text
    (folder / name).write_text(text.replace(old, new, 1), encoding="utf-8")


@pytest.mark.skipif(not BROKER, reason="VECTOR2_TEST_SERVICES_BROKER is not set")
async def test_a_stored_event_crosses_the_services_through_a_broker(tmp_path):
    database = os.environ.get("VECTOR2_TEST_SERVICES_DATABASE", "postgres")
    broker = os.environ.get("VECTOR2_TEST_SERVICES_BROKER_NAME", "nats")
    shop = Shop(tmp_path, "services")
    for name, text in FILES.items():
        (tmp_path / name).write_text(text, encoding="utf-8")
    api, service, unit = "features/payments/api.py", "features/payments/service.py", "features/orders/unit.py"
    change(tmp_path, api, "@contract\n", "@event(durable=True)\n@dataclass\nclass Charged:\n    order: int\n\n\n@contract\n")
    change(tmp_path, service, "import Paid,", "import Charged, Paid,")
    change(tmp_path, service, "send: Send[Paid]\n", "send: Send[Paid]\n    charged: Send[Charged]\n")
    change(tmp_path, service, 'await self.send(Paid(order, "x" * size))\n',
           'await self.send(Paid(order, "x" * size))\n        await self.charged(Charged(order))\n')
    change(tmp_path, unit, "from vector2 import ",
           "from pathlib import Path\n\nfrom vector2.events import listen\nfrom vector2 import ")
    change(tmp_path, unit, "import Paid, Payments", "import Charged, Paid, Payments")
    change(tmp_path, unit, "    payments: Payments\n", """    payments: Payments

    @listen
    async def heard(self, event: Charged) -> None:
        with (Path(__file__).parents[2] / "heard.txt").open("a") as file:
            file.write(f"{event.order}\\n")
""")
    change(tmp_path, "vector.toml", 'use = ["remote"]', f'use = ["remote", "{database}", "events", "{broker}"]')
    config = tmp_path / "vector.toml"
    config.write_text(config.read_text() + f'[events]\nforward = ["{broker}/out"]\n' + BROKER, encoding="utf-8")
    try:
        for name in ("payments", "orders"):
            shop.start(name)
            await shop.ready(name)
        # Several, because the services share the tables: the wrong one could be slow once.
        orders = list(range(5, 25))
        heard = tmp_path / "heard.txt"

        def arrived():
            return sorted(int(line) for line in heard.read_text().split()) if heard.exists() else []

        await pay(shop, *orders)
        until = asyncio.get_running_loop().time() + 40
        while len(arrived()) < len(orders):
            assert asyncio.get_running_loop().time() < until, f"only {arrived()} arrived"
            await asyncio.sleep(0.1)
        # Each one exactly once: nothing comes later.
        await asyncio.sleep(2)
        assert arrived() == orders
    finally:
        shop.stop()


@pytest.mark.skipif("VECTOR2_TEST_EVENTS" not in os.environ, reason="VECTOR2_TEST_EVENTS is not set")
@pytest.mark.parametrize(("lines", "word"), [
    ('receive = ["events"]\n', '"events" would be read by the services orders and payments'),
    ('[rabbitmq.receive_of]\norders = ["events"]\npayments = ["bills", "events"]\n', '"events" would be read by'),
    ('[rabbitmq.receive_of]\norder = ["events"]\n', "names order, but the services are orders, payments"),
])
async def test_two_services_with_one_queue_do_not_start(tmp_path, lines, word):
    shop = Shop(tmp_path, "services")
    change(tmp_path, "vector.toml", 'use = ["remote"]', 'use = ["remote", "sqlite", "events", "rabbitmq"]')
    config = tmp_path / "vector.toml"
    config.write_text(config.read_text() + '[db]\nkind = "sqlite"\nname = "shop.db"\n[rabbitmq]\ntls = false\n'
                      'servers = ["127.0.0.1:9"]\naccept = ["Charged"]\ntenants = ["events="]\n' + lines, encoding="utf-8")
    try:
        shop.start("orders")
        assert await asyncio.to_thread(shop.running["orders"].wait, 30) != 0
        log = (tmp_path / "orders.log").read_text(encoding="utf-8")
        assert word in log and "[rabbitmq.receive_of]" in log, log
    finally:
        shop.stop()
