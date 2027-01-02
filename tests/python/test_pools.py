"""`@on(blocking)` and `@on(cpu)`: slow plain code runs beside the event loop."""

import asyncio
import contextvars
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from vector2 import App, StartupError, blocking, cpu, on, on_start, query, service, unit
from vector2.errors import NotFound, Unavailable

LOCAL = threading.local()
WHO = contextvars.ContextVar("who", default="nobody")
CONFIG = "[server]\nhttp_tcp = true\n[pools]\nblocking = 2\ncpu = 1\n"


@service
class Slow:
    def __init__(self) -> None:
        self.ran: list[int] = []
        self.gate = threading.Event()

    @on(blocking)
    def sleep(self, seconds: float) -> str:
        """Sleeps."""
        time.sleep(seconds)
        return threading.current_thread().name

    @on(cpu)
    def add(self, one: int, *, two: int = 1) -> int:
        return one + two

    @on(blocking)
    def fail(self, stop: bool = False) -> int:
        raise StopIteration("odd") if stop else NotFound("no such file")

    @on(blocking)
    def wait(self, number: int) -> int:
        self.gate.wait(20)
        self.ran.append(number)
        return number

    @on(blocking)
    def context(self) -> str:
        before, _ = WHO.get(), WHO.set("changed in the thread")
        return before

    @on(blocking)
    def kept(self) -> int:
        LOCAL.count = getattr(LOCAL, "count", 0) + 1
        return LOCAL.count

    @on(blocking)
    def forgot(self) -> object:
        return self.add(1)

    @on(blocking)
    def own_loop(self) -> int:
        return asyncio.run(self.add(1))


@unit
class Work:
    slow: Slow

    @query(public=True)
    async def sleep(self, seconds: float) -> str:
        return await self.slow.sleep(seconds)

    @query(public=True)
    async def quick(self) -> int:
        return await self.slow.add(1, two=2)

    @query(public=True)
    @on(blocking)
    def handler(self, seconds: float) -> str:
        time.sleep(seconds)
        return "slept"

    @query(public=True)
    async def fail(self) -> int:
        return await self.slow.fail()

    @query(public=True)
    async def wait(self, number: int) -> int:
        return await self.slow.wait(number)

    @query(public=True)
    async def open(self) -> list[int]:
        self.slow.gate.set()
        return self.slow.ran


def app(config: str = CONFIG) -> App:
    return App(Work, config=config)


async def test_a_slow_method_does_not_hold_up_the_others(serving):
    async with serving(app()) as (client, _):
        start = time.monotonic()
        slow = [asyncio.create_task(client.call("GET", path)) for path in ("/work/sleep?seconds=1", "/work/handler?seconds=1")]
        await asyncio.sleep(0.2)
        assert (await client.call("GET", "/work/quick")).json == 3
        assert time.monotonic() - start < 0.9
        answers = [(await one).json for one in slow]
        assert "blocking" in answers[0] or "Dummy" in answers[0], answers
        assert answers[1] == "slept"
        # The two ran side by side.
        assert time.monotonic() - start < 1.8


async def test_a_start_hook_runs_in_a_thread(serving):
    seen = []

    @service
    class Model:
        @on_start
        @on(blocking)
        def load(self) -> None:
            time.sleep(0.2)
            seen.append(threading.current_thread() is threading.main_thread())

        @on_start
        async def full(self) -> None:
            # The numbers of vector.toml count here already: 2 run and 16 wait.
            slow = Slow()
            slow.gate.set()
            calls = await asyncio.gather(*(slow.wait(n) for n in range(40)), return_exceptions=True)
            seen.append(sum(isinstance(one, Unavailable) for one in calls) > 0)

        @on(cpu)
        def say(self) -> str:
            return WHO.get()

    @unit
    class Speak:
        model: Model

        @query(public=True)
        async def say(self) -> str:
            WHO.set("the caller")
            return await self.model.say()

    async with serving(App(Speak, provide=[Model], config=CONFIG)) as (client, _):
        assert seen == [False, True]
        assert (await client.call("GET", "/speak/say")).json == "the caller"


def test_a_db_function_is_refused():
    db = pytest.importorskip("vector2.db")

    class Task(db.Model, table="pool_task"):
        id: int = db.key()

    with pytest.raises(StartupError, match="has @db"):
        @on(blocking)
        @db.db
        def every(self) -> list[Task]:
            return db.find(Task)


async def test_an_error_keeps_its_class(serving):
    async with serving(app()) as (client, _):
        reply = await client.call("GET", "/work/fail")
        assert reply.status == 404 and "no such file" in reply.text


async def test_a_full_pool_answers_503_and_who_left_frees_a_place(serving):
    # Each call of the client takes a thread; a small computer has too few of them.
    asyncio.get_running_loop().set_default_executor(ThreadPoolExecutor(32))
    async with serving(app()) as (client, _):
        # 2 run, 16 wait: of 19 calls exactly one is refused, in whatever order they come in.
        tasks = {asyncio.create_task(client.call("GET", f"/work/wait?number={n}")) for n in range(19)}
        done, waiting = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        assert [one.result().status for one in done] == [503] and "@on(blocking)" in done.pop().result().text
        # The other pool still answers.
        assert (await client.call("GET", "/work/quick")).json == 3
        await client.call("GET", "/work/open")
        answers = [await one for one in waiting]
        assert [one.status for one in answers] == [200] * 18 and len({one.json for one in answers}) == 18


async def test_calls_that_come_at_once_get_every_place(serving):
    slow = Slow()
    async with serving(app()):
        # All in one turn of the loop: no thread has taken a call yet, and the 2 that run count all the same.
        calls = [asyncio.create_task(slow.wait(n)) for n in range(19)]
        await asyncio.sleep(0.1)
        slow.gate.set()
        answers = await asyncio.gather(*calls, return_exceptions=True)
    assert answers[:18] == list(range(18)) and isinstance(answers[18], Unavailable), answers


async def test_a_call_that_was_given_up_never_runs(serving):
    slow = Slow()
    # The app sets the sizes: 2 threads, and 16 calls wait.
    async with serving(app()):
        running = [asyncio.create_task(slow.wait(n)) for n in range(2)]
        await asyncio.sleep(0.3)
        left = [asyncio.create_task(slow.wait(100 + n)) for n in range(16)]
        await asyncio.sleep(0.1)
        with pytest.raises(Unavailable):
            await slow.wait(1000)
        for one in left:
            one.cancel()
        await asyncio.gather(*left, return_exceptions=True)
        # The places of those who left are free.
        last = asyncio.create_task(slow.wait(1000))
        await asyncio.sleep(0.1)
        slow.gate.set()
        assert await last == 1000 and await asyncio.gather(*running) == [0, 1]
    assert sorted(slow.ran) == [0, 1, 1000]


def test_a_busy_thread_does_not_hold_up_the_end():
    code = ("import asyncio, time\nfrom vector2 import blocking, on\n@on(blocking)\ndef slow(): time.sleep(60)\n"
            "async def main():\n    task = asyncio.create_task(slow())\n    await asyncio.sleep(0.3)\n    task.cancel()\n"
            "asyncio.run(main())\nprint('end')\n")
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, timeout=15)
    assert (done.returncode, done.stdout, done.stderr) == (0, "end\n", "")


async def test_the_context_goes_in_and_not_out():
    slow = Slow()
    WHO.set("ann")
    assert await slow.context() == "ann" and WHO.get() == "ann"


async def test_a_thread_keeps_what_a_library_stores_for_it():
    slow = Slow()
    counts = [await slow.kept() for _ in range(3)]
    assert max(counts) > 1, counts


async def test_nothing_is_awaited_in_a_thread():
    slow = Slow()
    for call in (slow.forgot, slow.own_loop):
        with pytest.raises(RuntimeError, match="nothing can be awaited"):
            await call()
    with pytest.raises(RuntimeError, match="StopIteration"):
        await slow.fail(True)


def test_wrong_marks_say_what_to_do():
    async def waits(): ...
    def gives(): yield 1
    for wrong, words in [(lambda: on(blocking)(waits), "async def"), (lambda: on(cpu)(gives), "yield"),
                         (lambda: on(waits), "Write @on"), (lambda: on(cpu)(Slow), "above a def")]:
        with pytest.raises(StartupError, match=words):
            wrong()


def test_the_names_and_the_numbers_are_checked():
    assert Slow.sleep.__doc__ == "Sleeps." and Slow.sleep.__name__ == "sleep"
    for line, words in [("blocking = 0", "blocking"), ("other = 1", "other")]:
        with pytest.raises(StartupError, match=words):
            app(f"[pools]\n{line}\n")
