"""The transaction of a handler, with a fake engine: when it begins, commits and rolls
back, and what a task gets that the handler left behind."""

import asyncio

import pytest
from vector2 import _engine
from vector2.db import build, call, context, steps
from vector2.errors import VectorError


class Engine:
    """Answers the services of a database module, and keeps what was asked."""

    def __init__(self) -> None:
        self.asked: list[tuple[str, tuple]] = []
        self.gate: asyncio.Event | None = None
        self.fails: Exception | None = None
        self.begins: asyncio.Event | None = None

    def module_ask(self, service, args, returns, entry):
        self.asked.append((service, args))
        return asyncio.ensure_future(self._answer(service))

    async def _answer(self, service):
        if service == "db.run/1":
            if self.gate is not None:
                await self.gate.wait()
            if self.fails is not None:
                raise self.fails
            return None
        if service == "db.begin/1":
            if self.begins is not None:
                await self.begins.wait()
            return 7
        return None

    def ends(self) -> list[bool]:
        return [args[1] for service, args in self.asked if service == "db.end/1"]


@pytest.fixture
def engine(monkeypatch) -> Engine:
    fake = Engine()
    monkeypatch.setattr(_engine, "module_ask", fake.module_ask, raising=False)
    return fake


async def write() -> None:
    await call.run("", 1, False, build.maker(steps.Nothing(), None), [])


def test_two_calls_share_one_transaction_that_commits(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            await write()
            await write()

    asyncio.run(main())
    assert [service for service, _ in engine.asked] == ["db.begin/1", "db.run/1", "db.run/1", "db.end/1"]
    assert engine.ends() == [True]


def test_an_error_of_the_handler_rolls_back_and_is_kept(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            await write()
            raise ValueError("mine")

    with pytest.raises(ValueError, match="mine"):
        asyncio.run(main())
    assert engine.ends() == [False]


def test_a_failed_call_that_was_caught_cannot_commit(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            engine.fails = ValueError("no")
            try:
                await write()
            except ValueError:
                pass

    with pytest.raises(VectorError, match="cannot be committed"):
        asyncio.run(main())
    assert engine.ends() == [False]


def test_the_commit_waits_for_a_call_of_a_task(engine) -> None:
    async def main() -> None:
        engine.gate = asyncio.Event()
        async with context.around("a", True, None):
            left = asyncio.create_task(write())
            while ("db.run/1" not in [service for service, _ in engine.asked]):
                await asyncio.sleep(0)
            asyncio.get_running_loop().call_later(0.01, engine.gate.set)
        await left

    asyncio.run(main())
    assert [service for service, _ in engine.asked][-1] == "db.end/1"
    assert engine.ends() == [True]


def test_a_task_that_waits_for_the_lock_cannot_begin_after_the_end(engine) -> None:
    async def main() -> None:
        engine.gate = asyncio.Event()
        async with context.around("a", True, None):
            first = asyncio.create_task(write())
            second = asyncio.create_task(write())
            while ("db.run/1" not in [service for service, _ in engine.asked]):
                await asyncio.sleep(0)
            asyncio.get_running_loop().call_later(0.01, engine.gate.set)
        await first
        with pytest.raises(RuntimeError, match="after its request has ended"):
            await second

    asyncio.run(main())
    assert [service for service, _ in engine.asked].count("db.begin/1") == 1


def test_a_reading_handler_needs_no_transaction(engine) -> None:
    async def main() -> None:
        async with context.around("a", False, None):
            await write()

    asyncio.run(main())
    assert [service for service, _ in engine.asked] == ["db.run/1"]


def test_a_begin_that_answers_after_the_cancellation_is_rolled_back(engine) -> None:
    async def handler() -> None:
        async with context.around("a", True, None):
            await write()

    async def main() -> None:
        engine.begins = asyncio.Event()
        running = asyncio.create_task(handler())
        while not engine.asked:
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running
        assert engine.ends() == []
        engine.begins.set()
        while not engine.ends():
            await asyncio.sleep(0)

    asyncio.run(main())
    assert engine.ends() == [False]
