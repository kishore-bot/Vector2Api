"""Python handlers behind the real HTTP/3 server. curl is the client."""

import asyncio
import contextlib
import logging
import os
import signal
import subprocess
import sys
import textwrap
import threading
import time
from dataclasses import dataclass
from contextvars import ContextVar
from typing import Annotated

import anyio
import pytest
from conftest import until

from vector2 import App, Caller, Limits, MaxLen, NotFound, Range, query, scope, unit
from vector2.core.osfs import selector_loop_factory

TOKENS = {"demo-blue": Caller("blue"), "demo-green": Caller("green")}


@dataclass
class Order:
    id: int
    customer_name: str


@dataclass
class Page:
    rows: list[Order]
    next_cursor: str | None


class Store:
    def __init__(self):
        self.rows = {
            tenant.lower(): [Order(2, f"{tenant} Two"), Order(1, f"{tenant} One")]
            for tenant in ("Blue", "Green")
        }


@unit(path="/v1/orders")
class Orders:
    store: Store

    @query(path="/")
    async def recent(self, caller: Caller, limit: Annotated[int, Range(1, 2)] = 2) -> Page:
        return Page(self.store.rows[caller.tenant][:limit], None)

    @query(path="/{id}")
    def one(self, caller: Caller, id: int) -> Order:
        for order in self.store.rows[caller.tenant]:
            if order.id == id:
                return order
        raise NotFound(f"order {id} does not exist")


@dataclass
class Nothing:
    """Written as `{}`."""


@dataclass
class Mixed:
    int: list[int]
    float: list[float]
    other: tuple[bool, bool, None]
    text: str
    empty: list[Nothing | list[int] | str]


def serve(app, tls, main):
    """Runs `main(server)` against a running app."""

    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def public(fn):
    return query(public=True)(fn)


def test_orders_match_the_native_lane(tls):
    async def main(server):
        async def get(path, token="demo-blue"):
            return await tls.get(server.port, path, token)

        blue = await get("/v1/orders?limit=2")
        assert (blue.status, blue.body) == (
            200,
            '{"rows":[{"id":2,"customer_name":"Blue Two"},'
            '{"id":1,"customer_name":"Blue One"}],"next_cursor":null}',
        )
        green = await get("/v1/orders?limit=1", "demo-green")
        assert green.json["rows"] == [{"id": 2, "customer_name": "Green Two"}]
        assert (await get("/v1/orders/1")).json == {"id": 1, "customer_name": "Blue One"}
        missing = await get("/v1/orders/7")
        assert (missing.status, missing.json) == (
            404,
            {"error": {"code": "E_NOT_FOUND", "message": "order 7 does not exist"}},
        )
        for path, token, status in [
            ("/v1/orders", None, 401),
            ("/v1/orders", "unknown", 401),
            ("/v1/orders?limit=3", "demo-blue", 400),
            ("/v1/orders?x=1", "demo-blue", 400),
            ("/v1/orders/x", "demo-blue", 400),
            ("/v1/nothing", "demo-blue", 404),
        ]:
            assert (await get(path, token)).status == status, path

    serve(App(Orders, provide=[Store()], tokens=TOKENS), tls, main)


def test_results_and_arguments(tls):
    class Loop(list):
        pass

    @unit(path="/")
    class Values:
        @public
        def all(self) -> Mixed:
            return Mixed(
                [0, -5, 2**63 - 1, 2**80],
                [1.5, -0.0, 1e300],
                (True, False, None),
                'é "x" \\ \n \x01 😀',
                [Nothing(), [], ""],
            )

        @public
        def args(self, text: str, n: int | None = None, s: Annotated[str, MaxLen(3)] = "abc") -> list[str | int | None]:
            return [text, n, s]

        @public
        async def nan(self) -> float:
            return float("nan")

        @public
        async def strange(self) -> str:
            return {1: 2}

        @public
        async def unknown(self) -> str:
            return object()

        @public
        async def endless(self) -> list[int]:
            loop = []
            loop.append(loop)
            return loop

    async def main(server):
        async def get(path):
            return await tls.get(server.port, path)

        assert (await get("/all")).json == {
            "int": [0, -5, 2**63 - 1, 2**80],
            "float": [1.5, -0.0, 1e300],
            "other": [True, False, None],
            "text": 'é "x" \\ \n \x01 😀',
            "empty": [{}, [], ""],
        }
        assert (await get("/args?text=a%20b%2Bc%C3%A9")).json == ["a b+cé", None, "abc"]
        assert (await get("/args?text=a+b")).json[0] == "a b", "a plus in a query is a space"
        assert (await get("/args?n=-7&s=&text=")).json == ["", -7, ""]
        for bad in ("/args", "/args?text=a&s=abcd", "/args?text=a&n=1.0"):
            assert (await get(bad)).status == 400, bad
        for wrong in ("/nan", "/strange", "/unknown", "/endless"):
            assert (await get(wrong)).status == 500, wrong

    serve(App(Values), tls, main)


def test_a_crash_is_logged_and_hidden_from_the_client(tls, caplog):
    @unit(path="/")
    class Crash:
        @public
        async def now(self) -> None:
            raise RuntimeError("secret detail")

        @public
        async def later(self) -> None:
            await asyncio.sleep(0.001)
            raise RuntimeError("secret detail")

        @public
        def plain(self) -> None:
            raise RuntimeError("secret detail")

        @public
        async def missing(self) -> None:
            await asyncio.sleep(0.001)
            raise NotFound("gone")

        @public
        async def ok(self) -> str:
            return "fine"

    async def main(server):
        for path in ("/now", "/later", "/plain"):
            reply = await tls.get(server.port, path)
            assert (reply.status, reply.error) == (500, "E_INTERNAL")
            assert "secret" not in reply.body
        assert (await tls.get(server.port, "/missing")).status == 404
        assert (await tls.get(server.port, "/ok")).json == "fine"

    with caplog.at_level(logging.ERROR, "vector2"):
        serve(App(Crash), tls, main)
    assert [r.getMessage() for r in caplog.records] == [
        "Crash.now failed",
        "Crash.later failed",
        "Crash.plain failed",
    ]
    assert "secret detail" in caplog.text


@unit(path="/")
class Slow:
    """`/wait` answers when the test sets `open`."""

    def __init__(self):
        self.open = asyncio.Event()
        self.started = 0
        self.cancelled = 0
        self.children = 0

    @public
    async def wait(self) -> str:
        self.started += 1
        try:
            async with scope() as s:
                s.start(self.child())
                await self.open.wait()
                s.cancel()
        except asyncio.CancelledError:
            self.cancelled += 1
            raise
        return "done"

    async def child(self):
        self.children += 1
        try:
            await asyncio.sleep(60)
        finally:
            self.children -= 1

    @public
    async def deadline(self) -> None:
        async with scope(deadline="20ms"):
            await asyncio.sleep(60)

    @public
    async def ping(self) -> str:
        return "pong"


def slow_app(**limits):
    """The app and its unit instance."""
    app = App(Slow, limits=Limits(**limits))
    return app, app._operations[0].call.__self__


def test_a_client_that_leaves_cancels_the_handler(tls, caplog):
    app, slow = slow_app()

    async def main(server):
        for n in (1, 2, 3):
            curl = await tls.start(server.port, "/wait", "--max-time", "0.5")
            await until(lambda n=n: slow.started == n and slow.children == 1)
            await curl.communicate()
            await until(lambda n=n: slow.cancelled == n, seconds=2)
            assert slow.children == 0
        await until(lambda: server.stats().in_flight == 0 and not server._native.tasks(), seconds=2)
        assert server.stats().cancelled == 3
        assert server._native.tasks() == []
        assert (await tls.get(server.port, "/ping")).json == "pong"

    serve(app, tls, main)
    assert not caplog.records, "leaving is not an error"


def test_a_client_that_vanishes_is_noticed_by_the_idle_timeout(tls):
    app, slow = slow_app(idle_timeout=1)

    async def main(server):
        curl = await tls.start(server.port, "/wait")
        await until(lambda: slow.started == 1)
        curl.kill()  # no goodbye reaches the server
        await curl.communicate()
        await until(lambda: slow.cancelled == 1, seconds=5)
        assert slow.children == 0

    serve(app, tls, main)


def test_deadlines(tls):
    app, slow = slow_app(request_deadline=0.2)

    async def main(server):
        scoped = await tls.get(server.port, "/deadline")
        assert (scoped.status, scoped.error) == (504, "E_DEADLINE")
        assert (await tls.get(server.port, "/wait")).status == 504
        await until(lambda: slow.cancelled == 1)

    serve(app, tls, main)


def test_overload(tls):
    app, slow = slow_app(max_inflight=1)

    async def main(server):
        waiting = asyncio.create_task(tls.get(server.port, "/wait"))
        await until(lambda: slow.started == 1)
        assert (await tls.get(server.port, "/ping")).status == 503
        slow.open.set()
        assert (await waiting).json == "done"
        await until(lambda: server.stats().in_flight == 0)
        assert (await tls.get(server.port, "/ping")).status == 200
        assert server.stats().shed == 1

    serve(app, tls, main)


def test_a_full_queue_answers_busy(tls):
    @unit(path="/")
    class Block:
        @public
        def block(self, n: int) -> int:
            time.sleep(0.5)  # nothing else can run meanwhile
            return n

    async def main(server):
        curl = await tls.start(
            server.port, "/block?n=[1-20]", "-Z", "-o", "/dev/null", "-w", "%{http_code}\n"
        )
        out, _ = await curl.communicate()
        codes = out.decode().split()
        assert len(codes) == 20
        assert set(codes) == {"200", "503"}
        assert codes.count("503") >= 10
        assert (await tls.get(server.port, "/block?n=1")).json == 1

    serve(App(Block, limits=Limits(max_queue=2)), tls, main)


def test_a_long_queue_is_worked_off(tls):
    @unit(path="/")
    class Burst:
        first = True

        @public
        def burst(self, n: int) -> int:
            if self.first:
                self.first = False
                time.sleep(0.5)  # the other requests pile up meanwhile
            return n

    async def main(server):
        curl = await tls.start(
            server.port,
            "/burst?n=[1-90]",
            *("-Z", "--parallel-max", "90", "--max-time", "5"),
            *("-o", "/dev/null", "-w", "%{http_code}\n"),
        )
        out, _ = await curl.communicate()
        assert out.decode().split() == ["200"] * 90

    serve(App(Burst), tls, main)


def test_a_thousand_requests_never_mix_tenants(tls, tmp_path):
    tenants = [f"tenant-{n}" for n in range(10)]
    waits = 0

    @unit(path="/")
    class Who:
        @query
        async def who(self, caller: Caller, n: int) -> list[str | int]:
            nonlocal waits
            if n % 2:
                waits += 1
                await asyncio.sleep(0.001 * (n % 3))
            async with scope() as s:
                name = s.start(self.name(caller))
            return [name.value, n]

        async def name(self, caller):
            await asyncio.sleep(0)
            return caller.tenant

    async def main(server):
        async def many(tenant):
            out = tmp_path / tenant
            out.mkdir()
            curl = await tls.start(
                server.port,
                "/who?n=[1-100]",
                *("-Z", "--parallel-max", "25", "-o", f"{out}/#1"),
                token=f"token-{tenant}",
            )
            assert await curl.wait() == 0
            for n in range(1, 101):
                assert (out / str(n)).read_text() == f'["{tenant}",{n}]'

        async with asyncio.TaskGroup() as group:
            for tenant in tenants:
                group.create_task(many(tenant))
        assert waits == 500
        await until(lambda: server.stats().in_flight == 0)
        assert server.stats().served == 1_000

    tokens = {f"token-{t}": Caller(t) for t in tenants}
    serve(App(Who, tokens=tokens), tls, main)


def test_context_variables_never_leak_into_another_request(tls):
    current = ContextVar("current", default="nobody")

    @unit(path="/")
    class Context:
        @public
        def plain(self, name: str) -> str:
            before = current.get()
            current.set(name)
            return before

        @public
        async def waiting(self, name: str) -> str:
            before = current.get()
            current.set(name)
            await asyncio.sleep(0)
            return before

    async def main(server):
        for path in ("/plain?name=a", "/waiting?name=b", "/plain?name=c", "/waiting?name=d"):
            assert (await tls.get(server.port, path)).json == "nobody", path

    serve(App(Context), tls, main)


def test_asyncio_libraries_work(tls):
    @unit(path="/")
    class Libraries:
        port = 0

        @public
        async def streams(self) -> str:
            reader, writer = await asyncio.open_connection("127.0.0.1", self.port)
            writer.write(b"hello\n")
            line = await reader.readline()
            writer.close()
            await writer.wait_closed()
            return line.decode().strip()

        @public
        async def threads(self) -> list[bool]:
            name = await asyncio.to_thread(lambda: threading.current_thread().name)
            return [name != threading.current_thread().name, asyncio.current_task() is not None]

        @public
        async def library(self) -> list[list[int] | bool]:
            done = []

            async def add(n):
                await anyio.sleep(0.001)
                done.append(n)

            async with anyio.create_task_group() as group:
                for n in range(3):
                    group.start_soon(add, n)
            with anyio.move_on_after(0.01) as limit:
                await anyio.sleep(60)
            return [sorted(done), limit.cancelled_caught]

    async def echo(reader, writer):
        writer.write((await reader.readline()).upper())
        await writer.drain()
        writer.close()

    app = App(Libraries)
    libraries = app._operations[0].call.__self__

    async def main(server):
        async with await asyncio.start_server(echo, "127.0.0.1", 0) as tcp:
            libraries.port = tcp.sockets[0].getsockname()[1]
            assert (await tls.get(server.port, "/streams")).json == "HELLO"
        assert (await tls.get(server.port, "/threads")).json == [True, True]
        assert (await tls.get(server.port, "/library")).json == [[0, 1, 2], True]

    serve(app, tls, main)


def test_graceful_stop(tls):
    app, slow = slow_app()

    async def main(server):
        waiting = asyncio.create_task(tls.get(server.port, "/wait"))
        await until(lambda: slow.started == 1)
        server.stop()
        await asyncio.sleep(0.3)
        assert not waiting.done()
        slow.open.set()
        assert (await waiting).json == "done"
        assert await server.finished() == 0

    serve(app, tls, main)
    assert slow.cancelled == 0


def test_a_forced_stop_still_runs_cleanup(tls):
    app, slow = slow_app(drain=0.1)

    async def main(server):
        curl = await tls.start(server.port, "/wait")
        await until(lambda: slow.started == 1)
        server.stop()
        assert await server.finished() == 1
        await curl.wait()

    serve(app, tls, main)
    assert (slow.cancelled, slow.children) == (1, 0)


def test_startup_errors(tls):
    app, _ = slow_app()

    async def main(server):
        again, _ = slow_app()
        with pytest.raises(OSError, match=f"127.0.0.1:{server.port}"):
            async with again.serve(port=server.port, **tls.files):
                pass
        with pytest.raises(ValueError, match="not an IP address"):
            async with again.serve("localhost", **tls.files):
                pass

    serve(app, tls, main)
    with pytest.raises(OSError, match="/nope"):
        asyncio.run(slow_app()[0].serve(cert="/nope", key="/nope").__aenter__(), loop_factory=selector_loop_factory())


PROGRAM = """
import asyncio, sys
from vector2 import App, Limits, query, unit

@unit(path="/")
class Demo:
    @query(public=True)
    async def ping(self) -> str:
        return "pong"

    @query(public=True)
    async def stuck(self) -> None:
        print("stuck", flush=True)
        await asyncio.sleep(60)

App(Demo, limits=Limits(drain=0.2)).run(port=0, cert=sys.argv[1], key=sys.argv[2])
"""


@pytest.mark.parametrize("sig", [signal.SIGTERM, signal.SIGINT])
@pytest.mark.parametrize("stuck", [False, True])
def test_run_handles_signals(tls, tmp_path, sig, stuck):
    program = tmp_path / "demo.py"
    program.write_text(textwrap.dedent(PROGRAM))
    process = subprocess.Popen(
        [sys.executable, str(program), tls.cert, tls.key],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=os.environ | {"PYTHONUNBUFFERED": "1"},
    )
    with contextlib.closing(process.stdout), contextlib.closing(process.stderr):
        try:
            line = process.stdout.readline()
            port = int(line.split(":")[2].split()[0])
            curl = None
            if stuck:
                curl = subprocess.Popen(tls.curl(port, "/stuck"))
                assert process.stdout.readline() == "stuck\n"
            else:
                assert asyncio.run(tls.get(port, "/ping"), loop_factory=selector_loop_factory()).json == "pong"
            process.send_signal(sig)
            assert process.wait(10) == int(stuck)
            assert process.stdout.read() == f"stopped, {int(stuck)} requests cut off\n"
            assert process.stderr.read() == ""
            if curl:
                assert curl.wait(10) != 0
        finally:
            process.kill()
