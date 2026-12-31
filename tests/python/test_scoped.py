"""`_loop.scoped` alone, with the steps of a made-up request: what the client hears
when a commit fails and a provider keeps the error to itself."""

import asyncio
import contextlib

import pytest
from vector2 import _loop


class Steps:
    """A command with one provider that is closed later (how 2: a generator)."""

    asker = late = hooks = sending = tenant = rights = once = lock = None
    calls = early = passes = is_async = plain = False
    wraps = writes = True
    name = "Orders.add"

    def __init__(self, provider) -> None:
        self.waits = [(2, provider)]

    def advance(self):
        return self.waits.pop() if self.waits else None

    def keep(self, made) -> None:
        pass

    def rules(self):
        return None

    def run(self) -> str:
        return "done"


def silent():
    with contextlib.suppress(Exception):
        yield


def honest():
    yield


@contextlib.asynccontextmanager
async def commit(tenant, writes, rights):
    yield
    raise OSError("the commit failed")


@pytest.fixture
def failing_commit():
    _loop.around.append(commit)
    yield
    _loop.around.remove(commit)


def test_a_failed_commit_is_never_told_as_done(failing_commit) -> None:
    with pytest.raises(RuntimeError, match="swallowed an error") as told:
        asyncio.run(_loop.scoped(Steps(silent()), None))
    assert isinstance(told.value.__cause__, OSError)


def test_the_error_of_a_commit_comes_as_it_is(failing_commit) -> None:
    with pytest.raises(OSError, match="the commit failed"):
        asyncio.run(_loop.scoped(Steps(honest()), None))


def test_a_good_commit_gives_the_answer() -> None:
    assert asyncio.run(_loop.scoped(Steps(silent()), None)) == "done"


class Plain(Steps):
    """A command with nothing to stack: the scope of the modules alone."""

    plain = wraps = True

    def __init__(self) -> None:
        self.waits = []


@contextlib.asynccontextmanager
async def heard(tenant, writes, rights):
    HEARD.append("enter")
    try:
        yield
    except BaseException as error:
        HEARD.append(type(error).__name__)
        raise
    HEARD.append("commit")


HEARD: list[str] = []


def test_a_plain_request_enters_the_scope_runs_and_leaves(monkeypatch):
    monkeypatch.setattr(_loop, "around", [heard])
    HEARD.clear()
    assert asyncio.run(_loop.scoped(Plain(), None)) == "done"
    assert HEARD == ["enter", "commit"]


class Failing(Plain):
    def run(self) -> str:
        raise KeyError("mine")


class Waiting(Plain):
    is_async = True

    def run(self):
        return asyncio.sleep(60)


def test_an_error_and_a_cancel_of_a_plain_request_reach_the_scope(monkeypatch):
    monkeypatch.setattr(_loop, "around", [heard])
    HEARD.clear()
    with pytest.raises(KeyError):
        asyncio.run(_loop.scoped(Failing(), None))

    async def main() -> None:
        running = asyncio.create_task(_loop.scoped(Waiting(), None))
        while HEARD[-1] != "enter":
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
    assert HEARD == ["enter", "KeyError", "enter", "CancelledError"]


class Ruled(Plain):
    """Its rule runs in the scope, before the handler."""

    def __init__(self, check) -> None:
        super().__init__()
        self.check = check

    def rules(self):
        return self.check()

    def run(self) -> str:
        HEARD.append("run")
        return "done"


async def refused() -> None:
    raise KeyError("rule")


@pytest.mark.parametrize("check, error", [(refused, "KeyError"), (lambda: asyncio.sleep(60), "CancelledError")])
def test_an_error_and_a_cancel_in_a_rule_run_no_handler(monkeypatch, check, error) -> None:
    monkeypatch.setattr(_loop, "around", [heard])
    HEARD.clear()

    async def main() -> None:
        running = asyncio.create_task(_loop.scoped(Ruled(check), None))
        while not HEARD:
            await asyncio.sleep(0)
        if error == "CancelledError":
            running.cancel()
        with pytest.raises(BaseException):
            await running

    asyncio.run(main())
    assert HEARD == ["enter", error]


@contextlib.asynccontextmanager
async def lost_commit(tenant, writes, rights):
    yield
    raise ValueError("not saved")


@contextlib.asynccontextmanager
async def slow_commit(tenant, writes, rights):
    yield
    HEARD.append("committing")
    await asyncio.sleep(60)


def test_an_error_and_a_cancel_of_the_commit_of_a_plain_request_are_heard(monkeypatch) -> None:
    monkeypatch.setattr(_loop, "around", [lost_commit])
    with pytest.raises(ValueError, match="not saved"):
        asyncio.run(_loop.scoped(Plain(), None))
    monkeypatch.setattr(_loop, "around", [slow_commit])
    HEARD.clear()

    async def main() -> None:
        running = asyncio.create_task(_loop.scoped(Plain(), None))
        while not HEARD:
            await asyncio.sleep(0)
        running.cancel()
        with pytest.raises(asyncio.CancelledError):
            await running

    asyncio.run(main())
