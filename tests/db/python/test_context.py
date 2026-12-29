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
        self.refuses = False
        self.unsaved = False

    def module_ask(self, service, args, returns, entry):
        self.asked.append((service, args))
        return asyncio.ensure_future(self._answer(service))

    async def _answer(self, service):
        if service in ("db.run/1", "db.first/1"):
            if service == "db.first/1":
                if self.refuses:
                    return b"w"
                if self.begins is not None:
                    await self.begins.wait()
            if self.gate is not None:
                await self.gate.wait()
            if self.fails is not None:
                raise self.fails
            return None
        if service == "db.begin/1":
            return 7
        if service == "db.end/1" and self.unsaved:
            raise ValueError("not saved")
        return None

    def services(self) -> list[str]:
        return [service for service, _ in self.asked]

    def numbers(self) -> list[int]:
        """The numbers that `db.first/1` was given for its new transactions."""
        return [args[4] for service, args in self.asked if service == "db.first/1"]

    def ended(self) -> list[int]:
        return [args[0] for service, args in self.asked if service == "db.end/1"]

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
    assert [service for service, _ in engine.asked] == ["db.first/1", "db.run/1", "db.end/1"]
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
            while ("db.first/1" not in engine.services()):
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
            while ("db.first/1" not in engine.services()):
                await asyncio.sleep(0)
            asyncio.get_running_loop().call_later(0.01, engine.gate.set)
        await first
        with pytest.raises(RuntimeError, match="after its request has ended"):
            await second

    asyncio.run(main())
    assert [service for service, _ in engine.asked].count("db.first/1") == 1


def test_a_reading_handler_needs_no_transaction(engine) -> None:
    async def main() -> None:
        async with context.around("a", False, None):
            await write()

    asyncio.run(main())
    assert [service for service, _ in engine.asked] == ["db.run/1"]


async def handler() -> None:
    async with context.around("a", True, None):
        await write()


@pytest.mark.parametrize("held", ["begins", "gate"])
def test_a_cancel_while_the_first_statement_runs_ends_its_transaction(engine, held) -> None:
    async def main() -> None:
        setattr(engine, held, asyncio.Event())
        running = asyncio.create_task(handler())
        while not engine.asked:
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
    assert engine.services() == ["db.first/1", "db.end/1"]
    assert engine.ended() == engine.numbers() and engine.ends() == [False]


def test_a_cancel_after_the_answer_came_and_before_it_was_read_ends_it_too(engine) -> None:
    async def main() -> None:
        engine.gate = asyncio.Event()
        running = asyncio.create_task(handler())
        while not engine.asked:
            await asyncio.sleep(0)
        engine.gate.set()
        await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
    assert engine.ended() == engine.numbers() and engine.ends() == [False]


def test_after_a_failed_first_statement_the_same_transaction_is_asked_for(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            engine.fails = ValueError("no")
            with pytest.raises(ValueError):
                await write()
            engine.fails = None
            await write()
            await write()

    with pytest.raises(VectorError, match="cannot be committed"):
        asyncio.run(main())
    assert engine.services() == ["db.first/1", "db.first/1", "db.run/1", "db.end/1"]
    assert engine.numbers()[0] == engine.numbers()[1] == engine.ended()[0]
    assert engine.ends() == [False]


def test_a_refused_begin_says_what_to_do_and_leaves_nothing(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            engine.refuses = True
            with pytest.raises(VectorError, match="before your first write"):
                await write()

    with pytest.raises(VectorError, match="cannot be committed"):
        asyncio.run(main())
    assert engine.services() == ["db.first/1"]


def test_a_call_that_answers_after_the_handler_ended_is_rolled_back(engine) -> None:
    async def main() -> None:
        engine.gate = asyncio.Event()
        with pytest.raises(ValueError):
            async with context.around("a", True, None):
                left = asyncio.create_task(write())
                while not engine.asked:
                    await asyncio.sleep(0)
                raise ValueError("mine")
        engine.gate.set()
        with pytest.raises(RuntimeError, match="after its request has ended"):
            await left

    asyncio.run(main())
    # Told at the end of the handler, and again when the late answer came.
    assert engine.ended() == engine.numbers() * 2 and engine.ends() == [False, False]


@pytest.mark.parametrize("named", [False, True])
def test_a_cancel_at_the_commit_still_ends_the_transaction(engine, named) -> None:
    async def body() -> None:
        async with context.around("a", True, None):
            if named:
                context.current.get().lock_name = "one"
            await write()

    async def main() -> None:
        running = asyncio.create_task(body())
        while "db.end/1" not in engine.services():
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
    # The commit may never have run in the module, so a rollback follows it.
    assert engine.ended() == engine.numbers() * 2 and engine.ends() == [True, False]


async def stored_by_a_module() -> None:
    """A transaction with a number of the module, as jobs and events begin it."""
    async with context.around("a", True, None):
        await context.transaction()


def test_a_failed_commit_ends_its_transaction_once(engine) -> None:
    engine.unsaved = True
    with pytest.raises(ValueError, match="not saved"):
        asyncio.run(stored_by_a_module())
    assert engine.ends() == [True]


def test_a_cancel_at_the_commit_of_a_module_transaction_ends_it(engine) -> None:
    async def main() -> None:
        running = asyncio.create_task(stored_by_a_module())
        while "db.end/1" not in engine.services():
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
    assert engine.ended() == [7, 7] and engine.ends() == [True, False]
