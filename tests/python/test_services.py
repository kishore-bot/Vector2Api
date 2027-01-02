"""The same feature code in `modular` and in `services` (`.claude/shapes.md`
part 3), and what must hold between services. In `services` each service is a
process of its own, started with `vector2 run --service NAME`."""

import asyncio
import contextlib
import json
import os
import random
import socket
import ssl
import subprocess
import sys
import time
from pathlib import Path

import pytest

from conftest import Client

FILES = {
    "features/__init__.py": "",
    "features/payments/__init__.py": """
from vector2 import Feature
from features.payments.service import PaymentService

payments = Feature(PaymentService)
""",
    "features/payments/api.py": """
from dataclasses import dataclass
from typing import Protocol

from vector2 import command, contract, query
from vector2.errors import Conflict


@dataclass
class Price:
    cents: int
    notes: list[str]


class Refused(Conflict):
    code = "E_REFUSED"


@contract
class Payments(Protocol):
    @query
    async def price(self, order: int) -> Price: ...
    @query
    async def missing(self, order: int) -> Price: ...
    @query
    async def refused(self) -> int: ...
    @command
    async def change(self, price: Price) -> None: ...
    @command
    async def charge(self, order: int, seconds: float = 0.0) -> int: ...
""",
    "features/payments/service.py": """
import asyncio
from pathlib import Path

from vector2 import service
from vector2.errors import NotFound

from features.payments.api import Payments, Price, Refused

kept = Price(5, [])
CHARGED = Path(__file__).parents[2] / "charged.txt"


@service
class PaymentService(Payments):
    async def price(self, order: int) -> Price:
        return kept

    async def missing(self, order: int) -> Price:
        raise NotFound("no such order")

    async def refused(self) -> int:
        raise Refused("not this one")

    async def change(self, price: Price) -> None:
        price.notes.append("seen")

    async def charge(self, order: int, seconds: float = 0.0) -> int:
        with CHARGED.open("a") as out:
            out.write(f"{order}\\n")
        await asyncio.sleep(seconds)
        return order
""",
    "features/orders/__init__.py": """
from vector2 import Feature
from features.orders.unit import Orders

orders = Feature(Orders, needs=("payments",))
""",
    "features/orders/unit.py": """
from vector2 import command, query, unit

from features.payments.api import Payments, Price, Refused


@unit(path="/orders")
class Orders:
    payments: Payments

    @query(path="/price", public=True)
    async def price(self) -> int:
        first = await self.payments.price(1)
        first.cents += 1
        return (await self.payments.price(1)).cents

    @command(path="/notes", public=True)
    async def notes(self) -> int:
        price = Price(1, [])
        await self.payments.change(price=price)
        return len(price.notes)

    @query(path="/missing", public=True)
    async def missing(self) -> int:
        return (await self.payments.missing(1)).cents

    @query(path="/refused", public=True)
    async def refused(self) -> str:
        try:
            await self.payments.refused()
        except Refused as error:
            return str(error)
        return "no error"

    @query(path="/wrong", public=True)
    async def wrong(self) -> int:
        return (await self.payments.price("one")).cents

    @command(path="/charge/{order}", public=True)
    async def charge(self, order: int) -> int:
        return await self.payments.charge(order)

    @command(path="/slow/{order}", public=True)
    async def slow(self, order: int) -> int:
        return await self.payments.charge(order, 3.0)
""",
    "app.py": """
from vector2 import App
from features.orders import orders
from features.payments import payments

app = App(orders, payments)

if __name__ == "__main__":
    app.run()
""",
}


def free_port() -> int:
    """Free for TCP and for UDP. Windows keeps rows of ports back, each for one of the two,
    so the ports are tried far from each other."""
    while True:
        port = random.randrange(49152, 65536)
        with (socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp,
              contextlib.suppress(OSError)):
            tcp.bind(("127.0.0.1", port))
            udp.bind(("127.0.0.1", port))
            return port


class Shop:
    def __init__(self, folder: Path, shape: str):
        self.folder, self.shape = folder, shape
        self.public = {"orders": free_port(), "payments": free_port()}
        self.peer = {"orders": free_port(), "payments": free_port()}
        self.running: dict[str, subprocess.Popen] = {}
        for name, text in FILES.items():
            path = folder / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.configure()

    def configure(self, needs: bool = True) -> None:
        text = f'[server]\nhttp_tcp = true\n[shape]\nkind = "{self.shape}"\n'
        if self.shape == "services":
            text += '[modules]\nuse = ["remote"]\n'
            for name, port in self.peer.items():
                text += f'[services.{name}]\nfeatures = ["{name}"]\nurl = "https://127.0.0.1:{port}"\n'
        (self.folder / "vector.toml").write_text(text, encoding="utf-8")

    def start(self, name: str, flavor: str = "dev") -> None:
        command = [sys.executable, "-m", "vector2", "run", "app.py", "--flavor", flavor,
                   "--port", str(self.public[name])]
        if self.shape == "services":
            command += ["--service", name]
        log = (self.folder / f"{name}.log").open("w")
        self.running[name] = subprocess.Popen(command, cwd=self.folder, stdout=log, stderr=subprocess.STDOUT)

    def client(self, name: str = "orders") -> Client:
        return Client(self.public[name])

    async def ready(self, name: str) -> None:
        until = time.monotonic() + 30
        while time.monotonic() < until:
            assert self.running[name].poll() is None, (self.folder / f"{name}.log").read_text()
            with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", self.public[name]), 1):
                return
            await asyncio.sleep(0.05)
        raise AssertionError(f"{name} did not start")

    def stop(self) -> None:
        for process in self.running.values():
            process.kill()
            process.wait(10)


@contextlib.asynccontextmanager
async def running(folder: Path, shape: str):
    shop = Shop(folder, shape)
    try:
        for name in ("payments", "orders") if shape == "services" else ("orders",):
            shop.start(name)
            await shop.ready(name)
        yield shop
    finally:
        shop.stop()


SHAPES = pytest.mark.parametrize("shape", ["modular", "services"])


@SHAPES
async def test_values_are_copies_and_the_call_is_the_same(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        assert (await shop.client().call("GET", "/orders/price")).json == 5
        assert (await shop.client().call("POST", "/orders/notes")).json == 0


@SHAPES
async def test_errors_are_the_same_classes(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        reply = await shop.client().call("GET", "/orders/missing")
        assert (reply.status, reply.error) == (404, "E_NOT_FOUND")
        assert (await shop.client().call("GET", "/orders/wrong")).status == 500
        assert (await shop.client().call("GET", "/orders/refused")).json == "not this one"


@SHAPES
async def test_a_command_runs_once(tmp_path, shape):
    async with running(tmp_path, shape) as shop:
        assert (await shop.client().call("POST", "/orders/charge/7")).json == 7
        assert (tmp_path / "charged.txt").read_text() == "7\n"


async def test_a_command_whose_answer_is_lost_is_uncertain_and_never_repeated(tmp_path):
    async with running(tmp_path, "services") as shop:
        waiting = asyncio.create_task(shop.client().call("POST", "/orders/slow/9"))
        while not (tmp_path / "charged.txt").exists():
            await asyncio.sleep(0.05)
        shop.running["payments"].kill()
        reply = await waiting
        assert (reply.status, reply.error) == (502, "E_UNCERTAIN")
        assert (tmp_path / "charged.txt").read_text() == "9\n"


async def test_a_peer_that_is_down_is_unavailable(tmp_path):
    async with running(tmp_path, "services") as shop:
        shop.running["payments"].kill()
        shop.running["payments"].wait(10)
        reply = await shop.client().call("POST", "/orders/charge/1")
        assert (reply.status, reply.error) == (503, "E_UNAVAILABLE")


async def test_the_listener_for_services_takes_nobody_without_a_certificate(tmp_path):
    async with running(tmp_path, "services") as shop:
        def ask():
            context = ssl.create_default_context()
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
            context.set_alpn_protocols(["h2"])
            with socket.create_connection(("127.0.0.1", shop.peer["payments"]), 5) as tcp:
                with context.wrap_socket(tcp) as tls:
                    tls.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
                    return tls.recv(64)

        with contextlib.suppress(ssl.SSLError, ConnectionError):
            assert await asyncio.to_thread(ask) == b""
        # The paths for services are not on the public port.
        assert (await shop.client("payments").call("GET", "/v2/describe")).status == 404


async def test_outside_dev_no_start_without_certificates(tmp_path):
    shop = Shop(tmp_path, "services")
    # A public certificate is there, so only those of the services are missing.
    assert vector2(tmp_path, "secrets", "services").returncode == 0
    config = tmp_path / "vector.toml"
    pair = 'cert = ".vector/services/dev/orders.crt"\nkey = ".vector/services/dev/orders.key"\n'
    config.write_text(config.read_text().replace("[server]\n", "[server]\n" + pair))
    shop.start("payments", "release")
    assert shop.running["payments"].wait(30) != 0
    assert "vector2 secrets services" in (tmp_path / "payments.log").read_text()


def vector2(folder: Path, *words: str, service: str = "") -> subprocess.CompletedProcess:
    environment = {**os.environ, "VECTOR_SERVICE": service}
    return subprocess.run([sys.executable, "-m", "vector2", *words], cwd=folder, env=environment,
                          capture_output=True, text=True, timeout=60)


def test_a_service_asks_only_features_that_it_names_in_needs(tmp_path):
    Shop(tmp_path, "services")
    feature = tmp_path / "features/orders/__init__.py"
    feature.write_text(feature.read_text().replace(', needs=("payments",)', ""))
    done = vector2(tmp_path, "check", "app.py", service="orders")
    assert done.returncode != 0 and "needs=" in done.stdout + done.stderr


def test_the_certificates_are_made_with_the_name_of_each_service(tmp_path):
    Shop(tmp_path, "services")
    assert vector2(tmp_path, "secrets", "services").returncode == 0
    made = {path.name for path in (tmp_path / ".vector/services/dev").iterdir()}
    assert {"ca.crt", "ca.key", "orders.crt", "orders.key", "payments.crt", "payments.key"} <= made


@SHAPES
async def test_a_lazy_service_is_made_by_the_first_call_of_another_service(tmp_path, shape):
    shop = Shop(tmp_path, shape)
    file = tmp_path / "features/payments/service.py"
    text = file.read_text(encoding="utf-8")
    assert text.count("@service\n") == 1
    text = text.replace("@service\n", "@service(lazy=True)\n").replace("import service\n", "import on_start, service\n")
    text += "\n    @on_start\n    async def warm(self) -> None:\n        print('payments are made', flush=True)\n"
    file.write_text(text, encoding="utf-8")
    owner = "payments" if shape == "services" else "orders"
    log = tmp_path / f"{owner}.log"
    try:
        for name in ("payments", "orders") if shape == "services" else ("orders",):
            shop.start(name)
            await shop.ready(name)
        assert "payments are made" not in log.read_text()
        replies = await asyncio.gather(*(shop.client().call("GET", "/orders/price") for _ in range(5)))
        assert [reply.json for reply in replies] == [5] * 5, log.read_text()
        assert log.read_text().count("payments are made") == 1
    finally:
        shop.stop()
