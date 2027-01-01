"""`transaction()` for modules, a scope inside the scope of a caller (a call of
another feature), and a `@db` function that writes, with a fake engine."""

import asyncio

import pytest
from vector2 import _engine, together
from vector2.db import build, call, context, steps
from vector2.errors import VectorError


class Engine:
    """Begins numbered transactions; `one_writer` answers None under a caller."""

    def __init__(self) -> None:
        self.asked: list[tuple[str, tuple]] = []
        self.one_writer = False
        self.last = 0

    def module_ask(self, service, args, returns, entry):
        self.asked.append((service, args))
        return asyncio.ensure_future(self._answer(service, args))

    async def _answer(self, service, args):
        if service != "db.begin/1":
            return None
        if self.one_writer and len(args) == 3:
            return None
        self.last += 1
        return self.last

    def begins(self) -> list[tuple]:
        return [args for service, args in self.asked if service == "db.begin/1"]


@pytest.fixture
def engine(monkeypatch) -> Engine:
    fake = Engine()
    monkeypatch.setattr(_engine, "module_ask", fake.module_ask, raising=False)
    return fake


def test_the_transaction_is_begun_once_and_given_again(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            assert await context.transaction() == 1
            assert await context.transaction() == 1

    asyncio.run(main())
    assert [service for service, _ in engine.asked] == ["db.begin/1", "db.end/1"]


def test_outside_a_command_there_is_none(engine) -> None:
    async def main() -> None:
        assert await context.transaction() is None
        for writes in (False, None):
            async with context.around("a", writes, None):
                assert await context.transaction() is None

    asyncio.run(main())
    assert engine.asked == []


def test_after_the_end_it_is_refused(engine) -> None:
    async def main() -> None:
        gate = asyncio.Event()

        async def late() -> None:
            await gate.wait()
            await context.transaction()

        async with context.around("a", True, None):
            left = asyncio.create_task(late())
        gate.set()
        with pytest.raises(RuntimeError, match="after its request has ended"):
            await left

    asyncio.run(main())


def test_a_scope_inside_another_names_the_transaction_of_its_caller(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            await context.transaction()
            async with context.around("a", True, None):
                assert await context.transaction() == 2

    asyncio.run(main())
    assert engine.begins() == [("", True), ("", True, 1)]


def test_one_writer_under_a_caller_is_refused_with_what_to_do(engine) -> None:
    async def main() -> None:
        engine.one_writer = True
        async with context.around("a", True, None):
            await context.transaction()
            with pytest.raises(VectorError, match="before your first write"):
                async with context.around("a", True, None):
                    await context.transaction()

    asyncio.run(main())


async def writing_call() -> None:
    await call.run("", 1, False, build.maker(steps.Nothing(), None), [], "Tasks.add")


def test_a_query_refuses_a_function_that_writes_before_anything_is_sent(engine) -> None:
    async def main() -> None:
        async with context.around("a", False, None):
            await writing_call()

    with pytest.raises(RuntimeError, match="Tasks.add writes.*use @command"):
        asyncio.run(main())
    assert engine.asked == []


def test_a_stream_may_write_and_each_call_stands_alone(engine) -> None:
    async def main() -> None:
        async with context.around("a", None, None):
            await writing_call()

    asyncio.run(main())
    assert [(service, args[1]) for service, args in engine.asked] == [("db.run/1", None)]


def test_without_a_scope_a_function_that_writes_runs(engine) -> None:
    asyncio.run(writing_call())
    assert [service for service, _ in engine.asked] == ["db.run/1"]


def test_a_command_inside_a_query_is_refused_before_it_begins(engine) -> None:
    async def main() -> None:
        async with context.around("a", False, None):
            async with context.around("a", False, None):
                with pytest.raises(VectorError, match="A query only reads"):
                    async with context.around("a", True, None):
                        raise AssertionError("the command ran")

    asyncio.run(main())
    assert engine.asked == []


def test_a_query_inside_a_command_may_not_call_a_command(engine) -> None:
    async def main() -> None:
        async with context.around("a", True, None):
            async with context.around("a", False, None):
                with pytest.raises(VectorError, match="A query only reads"):
                    async with context.around("a", True, None):
                        raise AssertionError("the command ran")
            async with context.around("a", True, None):
                assert await context.transaction() == 1

    asyncio.run(main())


def test_a_write_inside_together_is_refused_and_ends_nothing(engine) -> None:
    async def write() -> None:
        await call.run("", 1, False, build.maker(steps.Nothing(), None), [], "Orders.add")

    async def main() -> None:
        async with context.around("a", True, None):
            with pytest.raises(RuntimeError, match=r"together\(\) and scope\(\) take only reads"):
                await together(write())
            # Outside of it the same call works.
            await write()

    asyncio.run(main())
    assert [service for service, _ in engine.asked] == ["db.first/1", "db.end/1"]
