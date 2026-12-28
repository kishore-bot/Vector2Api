"""`_loop.scoped` alone, with the steps of a made-up request: what the client hears
when a commit fails and a provider keeps the error to itself."""

import asyncio
import contextlib

import pytest
from vector2 import _loop


class Steps:
    """A command with one provider that is closed later (how 2: a generator)."""

    asker = hooks = sending = tenant = rights = once = lock = None
    calls = early = passes = is_async = False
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
