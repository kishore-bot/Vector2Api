"""Work outside the event loop, the watchdog for work inside it, and `shield`."""

import asyncio
import contextvars
import logging
import os
import subprocess
import threading
import time

import pytest
from conftest import until

from vector2 import App, Limits, Overloaded, Pool, blocking, cpu, on, query, scope, shield, unit


@on(blocking)
def thread_name(prefix: str, *, suffix: str = "") -> str:
    """Says where it runs."""
    return prefix + threading.current_thread().name + suffix


@on(cpu)
def process_id(add: int = 0) -> int:
    return os.getpid() + add


@on(cpu)
def fails() -> None:
    raise ValueError("from the worker")


@on(cpu)
def dies() -> None:
    os._exit(3)


async def test_blocking_work_runs_in_a_thread():
    name = await thread_name("<", suffix=">")
    assert name.startswith("<vector2-blocking") and name.endswith(">")
    assert thread_name.__name__ == "thread_name" and thread_name.__doc__ == "Says where it runs."

    user = contextvars.ContextVar("user")
    user.set("ana")
    assert await on(blocking)(lambda: user.get())() == "ana"


async def test_cpu_work_runs_in_a_process_and_survives_a_crash():
    from concurrent.futures import BrokenExecutor

    pid = await process_id()
    assert pid != os.getpid()
    assert await process_id(add=1_000_000) > 1_000_000
    with pytest.raises(ValueError, match="from the worker"):
        await fails()
    with pytest.raises(BrokenExecutor):
        await dies()
    assert await process_id() != os.getpid(), "a new worker takes over"


async def test_a_full_pool_refuses():
    pool = Pool("small", size=1, queue=1)
    go = threading.Event()

    @on(pool)
    def wait() -> bool:
        return go.wait(10)

    async with asyncio.timeout(10), scope() as s:
        first, second = s.start(wait()), s.start(wait())
        with pytest.raises(Overloaded, match="'small'"):
            await wait()
        go.set()
    assert (first.value, second.value) == (True, True)
    assert await wait(), "places are free again"


async def test_a_cancelled_call_keeps_its_place_until_it_returns():
    pool = Pool("small", size=1, queue=0)
    go = threading.Event()

    @on(pool)
    def wait() -> bool:
        return go.wait(10)

    with pytest.raises(TimeoutError):
        async with asyncio.timeout(0.05):
            await wait()
    with pytest.raises(Overloaded):
        await wait()
    go.set()
    await until(lambda: pool._used == 0)
    assert await wait()


def test_pool_mistakes():
    with pytest.raises(TypeError, match="plain functions"):

        @on(blocking)
        async def waits(): ...

    with pytest.raises(TypeError, match="cannot run on cpu"):

        @on(cpu)
        def inside(): ...

    with pytest.raises(TypeError, match="cannot run on cpu"):
        on(cpu)(lambda: 1)
    for wrong in ({"size": 0, "queue": 1}, {"size": 1, "queue": -1}):
        with pytest.raises(ValueError):
            Pool("wrong", **wrong)


@unit
class Slow:
    @query(public=True)
    def blocks(self) -> int:
        time.sleep(0.6)
        return 1

    @query(public=True)
    async def blocks_later(self) -> int:
        await asyncio.sleep(0.01)
        # Blocks inside the standard library. The report names this line.
        subprocess.run(["sleep", "0.6"], check=True)
        return 1

    @query(public=True)
    async def waits(self) -> int:
        await asyncio.sleep(0.6)
        return await on(blocking)(time.sleep)(0.3) or 1


async def test_blocking_the_loop_is_reported_with_its_line(tls, caplog):
    def reports():
        return [r.getMessage() for r in caplog.records if "held up" in r.getMessage()]

    with caplog.at_level(logging.WARNING, "vector2"):
        async with App(Slow).serve(**tls.files) as server:
            assert (await tls.get(server.port, "/slow/waits")).status == 200
            assert reports() == []
            for path, name in (("blocks", "Slow.blocks"), ("blocks-later", "Slow.blocks_later")):
                for _ in range(2):
                    assert (await tls.get(server.port, f"/slow/{path}")).status == 200
                await until(lambda: len(reports()) > 0)
                (report,) = reports()
                assert report.startswith(f"{name} ({__file__}:") and "@on(blocking)" in report
                caplog.clear()
        async with App(Slow, limits=Limits(slow_step=0)).serve(**tls.files) as server:
            await tls.get(server.port, "/slow/blocks")
        assert reports() == []
    await until(lambda: not any(t.name == "vector2-watchdog" for t in threading.enumerate()))


async def test_shield_finishes_cleanup():
    steps = []

    async def cleanup():
        steps.append("begin")
        await asyncio.sleep(0.03)
        steps.append("end")
        return "done"

    async def work():
        try:
            await asyncio.sleep(60)
        finally:
            steps.append(await shield(cleanup()))

    assert await shield(cleanup()) == "done"
    steps.clear()
    task = asyncio.create_task(work())
    await asyncio.sleep(0)
    task.cancel()
    await asyncio.sleep(0.01)
    assert steps == ["begin"]
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert steps == ["begin", "end"]


async def test_shield_has_a_limit_and_passes_errors():
    async def fails():
        raise ValueError("cleanup")

    with pytest.raises(ValueError, match="cleanup"):
        await shield(fails())
    with pytest.raises(TimeoutError):
        await shield(asyncio.sleep(60), "20ms")


async def test_ten_thousand_scopes_leave_nothing_behind():
    # Debug mode records a stack per task, which takes minutes here.
    asyncio.get_running_loop().set_debug(False)

    async def child():
        await asyncio.sleep(0)

    async def one():
        async with scope(deadline="30s") as s:
            s.start(child())

    before = asyncio.all_tasks()
    for _ in range(100):
        await asyncio.gather(*(one() for _ in range(100)))
    assert asyncio.all_tasks() == before
