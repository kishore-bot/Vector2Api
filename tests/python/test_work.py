"""Door 3: a module runs a marked method that is no route. The fixture `work` must
be installed and VECTOR2_TEST_WORK set, except for the first tests."""

import asyncio
import contextlib
import functools
import json
import os
import signal
import sys
import threading
from dataclasses import dataclass
from typing import Protocol

import pytest

from vector2 import App, Caller, Inject, Invalid, _loop, command, contract, query, repo, service, unit
from vector2._engine import ModuleError, module_ask
from vector2.errors import Forbidden, NotFound, StartupError, Unavailable

needs_fixture = pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_WORK"), reason="VECTOR2_TEST_WORK is not set")

CONFIG = '[server]\nhttp_tcp = true\n[limits]\nmax_work = 2\ndrain = 0.5\n[modules]\nuse = ["work"]\n'


@dataclass(frozen=True)
class Options:
    at_ready: bool = False
    retries: int = 3


def work(fn=None, /, **options):
    def leave(method):
        method.__vector_work__ = ("work", Options(**options))
        return method

    return leave if fn is None else leave(fn)


def logged(fn):
    @functools.wraps(fn)
    async def inner(*args, **kwargs):
        return await fn(*args, **kwargs)

    return inner


@dataclass
class Item:
    name: str
    count: int = 1


SEEN: list = []
STOPPED: list = []
SCOPES: list = []
SLOW = 30


@contextlib.asynccontextmanager
async def scope(tenant, writes, rights):
    """Stands for the transaction of a database module."""
    try:
        yield
    except BaseException:
        SCOPES.append(("rollback", tenant, writes))
        raise
    SCOPES.append(("commit", tenant, writes))


@repo
class Store:
    @work
    async def go(self) -> None: ...


@contract
class Prices(Protocol):
    @query
    async def of(self, name: str) -> int: ...


@service
class PriceBook(Prices):
    async def of(self, name: str) -> int:
        return len(name)


@dataclass
class Longer(Item):
    note: str = "never-leaves"


@service
class Mailer:
    @work
    async def send(self, item: Item, times: int = 2) -> list[str]:
        return [item.name] * (item.count * times)


@unit
class Shop:
    prices: Prices
    mailer: Mailer

    @command(public=True)
    async def ping(self) -> str:
        return "pong"

    @work(at_ready=True)
    async def hello(self) -> str:
        return "hello"

    @work
    @logged
    async def whoami(self, caller: Caller, note: str = "-") -> str:
        SEEN.append((caller.tenant, caller.user_id, _loop.work_id.get(), note))
        return f"{caller.tenant}/{caller.user_id}"

    @work
    async def export(self) -> list[Item]:
        return [Longer("a")]

    @work
    async def quiet(self) -> None:
        return Longer("b")

    @work
    async def price(self, name: str, mailer: Inject[Mailer]) -> int:
        return await self.prices.of(name)

    @work
    async def broken(self) -> None:
        raise ValueError("secret detail")

    @work
    async def missing(self) -> None:
        raise NotFound("there is no such order")

    @work
    async def slow(self) -> None:
        try:
            await asyncio.sleep(SLOW)
        except asyncio.CancelledError:
            STOPPED.append(_loop.work_id.get())
            raise

    @query(public=True)
    async def plain(self) -> str:
        return await self.hello()


def app(config: str = CONFIG) -> App:
    return App(Shop, config=config)


@contextlib.asynccontextmanager
async def served(config: str = CONFIG):
    SEEN.clear()
    STOPPED.clear()
    SCOPES.clear()
    _loop.around.append(scope)
    try:
        async with app(config).serve(port=0) as server:
            yield server
    finally:
        _loop.around.remove(scope)


async def works() -> dict:
    rows = await module_ask("work.works/1", ("work",), None, "")
    return {row[1]: row for row in rows}


def args(number, tenant="one", user="ann", given=b"{}", seconds=30, name="job-1", limited=False):
    return (number, tenant, user, ["shop.read"], given, seconds, name, limited)


async def run(number, **how):
    status, body = await module_ask("work.work/1", args(number, **how), None, "")
    return status, json.loads(body)


def test_a_mark_of_a_module_that_is_not_in_use_says_how_to_get_it():
    @unit
    class Lonely:
        @work
        async def go(self) -> None: ...

    with pytest.raises(StartupError, match="vector2 install work"):
        App(Lonely, config="[server]\nhttp_tcp = true\n")


def test_a_mark_on_a_repo_is_refused():
    @unit
    class Reads:
        store: Store

    with pytest.raises(StartupError, match="no unit and no @service"):
        App(Reads, config="[server]\nhttp_tcp = true\n")


@needs_fixture
def test_a_route_that_is_work_too_is_refused():
    @unit
    class Both:
        @command
        @work
        async def go(self) -> None: ...

    with pytest.raises(StartupError, match="route and work"):
        App(Both, config=CONFIG)


@needs_fixture
def test_an_input_that_cannot_travel_is_refused():
    @unit
    class Odd:
        @work
        async def go(self, thing: object) -> None: ...

    with pytest.raises(StartupError):
        App(Odd, config=CONFIG)


@needs_fixture
async def test_a_module_sees_its_works_with_options_and_schema():
    async with served():
        found = await works()
        number, name, options, schema, *_ = found["Mailer.send"]
        assert dict(options) == {"at_ready": False, "retries": 3}
        assert set(json.loads(schema)["properties"]) == {"item", "times"}
        assert json.loads(found["Shop.whoami"][3])["properties"].keys() == {"note"}


@needs_fixture
async def test_another_module_is_refused():
    async with served():
        with pytest.raises(Forbidden):
            await module_ask("work.works/1", ("jobs",), None, "")


@needs_fixture
async def test_a_run_commits_for_the_tenant_of_the_row():
    async with served():
        found = await works()
        assert await run(found["Shop.whoami"][0], tenant="two", user="bo") == (200, "two/bo")
        assert SEEN == [("two", "bo", "job-1", "-")]
        assert ("commit", "two", True) in SCOPES
        assert _loop.work_id.get() is None


@needs_fixture
async def test_values_are_injected_and_a_contract_works_inside():
    async with served():
        found = await works()
        assert await run(found["Shop.price"][0], given=b'{"name": "four"}') == (200, 4)
        sent = await run(found["Mailer.send"][0], given=b'{"item": {"name": "a"}}')
        assert sent == (200, ["a", "a"])


@needs_fixture
async def test_a_result_holds_only_the_declared_fields():
    async with served():
        found = await works()
        assert await run(found["Shop.export"][0]) == (200, [{"name": "a", "count": 1}])
        # `-> None` promises nothing: a job that gives something back still succeeds.
        assert (await run(found["Shop.quiet"][0]))[0] == 200


@needs_fixture
async def test_an_error_rolls_back_and_hides_its_text():
    async with served():
        found = await works()
        status, body = await run(found["Shop.broken"][0])
        assert status == 500 and body["error"]["code"] == "ValueError"
        assert "secret" not in json.dumps(body)
        assert ("rollback", "one", True) in SCOPES
        status, body = await run(found["Shop.missing"][0])
        assert status == 404 and body["error"]["message"] == "there is no such order"


@needs_fixture
async def test_an_input_that_does_not_fit_is_refused():
    async with served():
        found = await works()
        with pytest.raises(Invalid, match="does not fit"):
            await run(found["Shop.price"][0], given=b'{"name": 1}')
        with pytest.raises(Forbidden):
            await run(found["Shop.whoami"][0], tenant=None, user=None)


@needs_fixture
async def test_a_run_takes_eight_values_and_the_last_is_a_bool():
    async with served():
        found = await works()
        given = args(found["Shop.hello"][0], limited=True)
        status, body = await module_ask("work.work/1", given, None, "")
        assert (status, json.loads(body)) == (200, "hello")
        for bad in (given[:-1], (*given, False), (*given[:-1], 1)):
            with pytest.raises(Invalid, match="limited"):
                await module_ask("work.work/1", bad, None, "")


@needs_fixture
async def test_full_seats_answer_at_once_and_a_time_limit_ends_a_run():
    async with served():
        found = await works()
        slow = found["Shop.slow"][0]
        first = asyncio.ensure_future(run(slow, seconds=1))
        second = asyncio.ensure_future(run(slow, seconds=1))
        await asyncio.sleep(0.1)
        with pytest.raises(Unavailable):
            await run(slow)
        assert [status for status, _ in await asyncio.gather(first, second)] == [504, 504]


@needs_fixture
async def test_a_module_that_stops_waiting_cancels_the_run():
    async with served():
        found = await works()
        given_up = await module_ask("work.cancel/1", (*args(found["Shop.slow"][0]), 100), None, "")
        assert given_up is True
        await asyncio.sleep(0.2)
        assert STOPPED == ["job-1"]


@needs_fixture
async def test_a_stop_gives_running_work_its_time_and_then_cancels_it():
    async with served():
        found = await works()
        running = asyncio.ensure_future(run(found["Shop.slow"][0]))
        await asyncio.sleep(0.1)
    assert STOPPED == ["job-1"]
    running.cancel()
    with contextlib.suppress(asyncio.CancelledError, ModuleError):
        await running


@needs_fixture
async def test_work_and_routes_run_in_ready_before_the_port_is_open():
    async with served():
        seen = await module_ask("work.seen/1", (), None, "")
        assert seen[0][0] == 200 and seen[0][1] == b'"hello"'
        assert seen[1][0] == 200


@needs_fixture
async def test_a_plain_call_stays_a_python_call():
    async with served():
        assert await Shop().hello() == "hello"


class Jobs:
    def __init__(self, *jobs):
        self.jobs = list(jobs)
        self.answers = []

    def next(self):
        return self.jobs.pop(0) if self.jobs else None

    def done(self, code, text):
        self.answers.append((code, text))


@needs_fixture
def test_a_served_command_runs_work_without_a_port():
    jobs = Jobs(("work.command/1", "", ["run", "Shop.hello"]))
    _loop.run_served(app(), jobs, ".", "dev")
    assert jobs.answers == [(0, '200 "hello"\n')]


@needs_fixture
def test_a_route_answers_in_an_app_without_a_port():
    jobs = Jobs(("work.command/1", "", ["seen"]))
    _loop.run_served(app(), jobs, ".", "dev")
    code, text = jobs.answers[0]
    # The last line is the route that `ready` called.
    assert code == 0 and text.splitlines()[-1].startswith("200 ")


@needs_fixture
@pytest.mark.skipif(sys.platform == "win32", reason="sends SIGINT to the process")
def test_a_signal_ends_a_served_command_that_waits():
    jobs = Jobs(("work.command/1", "", ["wait"]))
    timer = threading.Timer(2, os.kill, (os.getpid(), signal.SIGINT))
    timer.start()
    try:
        _loop.run_served(app(), jobs, ".", "dev")
    finally:
        timer.cancel()
    assert jobs.answers == [(0, "")]


@needs_fixture
@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_DOOR"), reason="VECTOR2_TEST_DOOR is not set")
async def test_the_work_of_another_module_cannot_be_run():
    def other(method):
        method.__vector_work__ = ("door", Options())
        return method

    @unit
    class Mixed:
        @other
        async def theirs(self) -> None: ...

    config = CONFIG.replace('["work"]', '["work", "door"]')
    async with App(Mixed, config=config, tokens={"a": Caller("acme", "ann")}).serve(port=0):
        # The only method, so it has number 0.
        with pytest.raises(Forbidden):
            await run(0)
