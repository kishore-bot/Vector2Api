"""`lazy=True`: the object is made before the first call that can reach it, whatever
the door, and nothing of that call gets into it."""

import asyncio
import contextvars
import logging
import subprocess
import sys
from collections.abc import AsyncIterator
from dataclasses import dataclass
from types import SimpleNamespace
from typing import Protocol

import pytest

from vector2 import (
    App, Call, Caller, Conflict, Feature, Flow, Inject, NotFound, Session, StartupError, command, contract, event, guard, on_error, on_start,
    on_stop, on_success, provider, query, repo, service, session, state, stream, unit,
)
from vector2 import _loop, _rights
from vector2._flows import scope as sending
from conftest import TCP, make_tables
from test_session import Socket

ANN = Caller("acme", "ann", ("things:read",))
TOKENS = {"ann": ANN}
WHO = contextvars.ContextVar("who", default="nobody")
# What happened, in order. Emptied by each test.
SEEN: list[str] = []


def make() -> SimpleNamespace:
    """The classes of the app. In a function: a class with hooks at the top of a file is
    asked for by every other app of this process."""

    @service(lazy=True)
    class Model:
        wait = 0.0
        fails = 0

        def __init__(self) -> None:
            SEEN.append("made")
            self.answer = 42
            # What of the request can be seen from here.
            self.inside = (WHO.get(), _loop.asker.get(), _loop.running.get(), _loop.carried.get(), sending.get())

        @on_start(timeout=5)
        async def load(self) -> None:
            self.inside += (WHO.get(), _loop.asker.get(), _loop.running.get(), _rights.held())
            await asyncio.sleep(self.wait)
            if type(self).fails:
                type(self).fails -= 1
                self.half = True
                raise OSError("no model file")
            SEEN.append("loaded")

        @on_stop
        async def drop(self) -> None:
            SEEN.append("stopped")

        def ask(self) -> int:
            return self.answer

    @service
    class Between:
        """Not lazy itself: it only holds one."""

        model: Model

    @contract
    class Forecasts(Protocol):
        @query
        async def next(self) -> int: ...

    @service
    class ForecastService(Forecasts):
        between: Between

        async def next(self) -> int:
            return self.between.model.ask()

    @unit
    class Doors:
        between: Between

        @query(public=True)
        async def later(self) -> int:
            WHO.set("a request")
            return self.between.model.ask()

        @query(public=True)
        def plain(self) -> int:
            return self.between.model.ask()

        @stream(public=True)
        async def live(self) -> AsyncIterator[int]:
            yield self.between.model.ask()

        @query(allow="things:read")
        async def closed(self) -> int:
            return self.between.model.ask()

    @unit
    class Parameter:
        @query(public=True)
        async def one(self, model: Inject[Model]) -> int:
            return model.ask()

        @query(public=True)
        async def other(self) -> str:
            return "no model"

    @unit
    class Offers:
        forecasts: Forecasts

        @query(public=True)
        async def next(self) -> int:
            return await self.forecasts.next()

    return SimpleNamespace(**locals())


# The classes of the test that runs.
P = SimpleNamespace()


@pytest.fixture(autouse=True)
def fresh():
    SEEN.clear()
    P.__dict__.update(vars(make()))


def app(*units, provide=(), config=TCP) -> App:
    return App(*(units or (P.Doors,)), provide=[P.Model, P.Between, *provide], config=config, tokens=TOKENS)


@pytest.mark.parametrize("path", ["later", "plain", "live"])
async def test_the_first_call_makes_it_whatever_the_door(serving, path):
    async with serving(app()) as (client, _):
        assert SEEN == []
        for _ in range(2):
            reply = await client.call("GET", f"/doors/{path}")
            assert (reply.status, reply.text.strip()) == (200, "42"), reply.text
        assert SEEN == ["made", "loaded"]
    assert SEEN == ["made", "loaded", "stopped"]


async def test_as_a_parameter_only_that_route_makes_it(serving):
    async with serving(app(P.Parameter)) as (client, _):
        assert (await client.call("GET", "/parameter/other")).json == "no model"
        assert SEEN == []
        assert (await client.call("GET", "/parameter/one")).json == 42
    assert SEEN == ["made", "loaded", "stopped"]


async def test_behind_a_contract_of_another_feature(serving):
    features = Feature(P.ForecastService, name="forecasts"), Feature(P.Offers, name="offers")
    async with serving(app(*features)) as (client, _):
        assert SEEN == []
        assert (await client.call("GET", "/offers/next")).json == 42


async def test_what_is_never_used_is_never_made_and_never_stopped(serving):
    async with serving(app()):
        pass
    assert SEEN == []


async def test_nothing_of_the_first_request_gets_in(serving):
    held = []

    @unit
    class Look:
        model: P.Model

        @query(allow="things:read")
        async def inside(self, caller: Caller) -> int:
            assert caller.user_id == "ann"
            held.append(self.model.inside)
            return self.model.ask()

    async with serving(app(Look)) as (client, _):
        assert (await client.call("GET", "/look/inside", headers=client.bearer("ann"))).json == 42
    who, asker, running, carried, box, *after = held[0]
    assert (who, asker, running, carried, box) == ("nobody", None, (None,), None, None)
    assert after == ["nobody", None, (None,), _rights.OWN]


@event(shared=True)
@dataclass
class Asked:
    number: int


@dataclass
class Line:
    text: str


async def test_a_session_and_a_state_make_it_too(serving):
    @unit
    class Live:
        between: P.Between

        @session(public=True)
        async def room(self, session: Session[Line, Line]) -> None:
            async for line in session:
                await session.send(Line(f"{line.text} {self.between.model.ask()}"))

        @state(on=Asked)
        async def total(self) -> int:
            return self.between.model.ask()

        @stream(allow="things:read")
        def totals(self) -> Flow[int]:
            return self.total.flow()

    async with serving(app(Live)) as (client, _):
        assert SEEN == []

        def talk() -> str:
            wire = Socket(client.port, "/live/room")
            wire.send('{"text": "ask"}')
            return wire.receive()[1].decode()

        assert "ask 42" in await asyncio.to_thread(talk)
        assert SEEN == ["made", "loaded"]
    SEEN.clear()
    async with serving(app(Live)) as (client, _):
        conn = await asyncio.to_thread(client.open, "GET", "/live/totals", headers=client.bearer("ann"))
        reply = await asyncio.to_thread(conn.getresponse)
        got = b""
        while not got.strip():
            got = await asyncio.to_thread(reply.readline)
        assert got.strip() == b"42" and SEEN == ["made", "loaded"]
        conn.close()


async def test_a_job_makes_it_when_only_the_job_needs_it(serving, tmp_path):
    jobs = pytest.importorskip("vector2.jobs")
    config = f'[modules]\nuse = ["db", "sqlite", "jobs"]\n[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/lazy.db"\n'
    (tmp_path / "vector.toml").write_text(config)
    (tmp_path / "app.py").write_text(
        "from vector2 import App, query, unit\nfrom vector2.jobs import job\n@unit\nclass A:\n    @job()\n"
        "    async def work(self) -> None: ...\n    @query(public=True)\n    def one(self) -> int: return 1\napp = App(A)\n")
    made = subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=tmp_path, capture_output=True, text=True)
    assert made.returncode == 0, made.stderr
    done = asyncio.Event()

    @unit
    class Worker:
        @jobs.job()
        async def forecast(self, day: int, model: Inject[P.Model]) -> None:
            SEEN.append(f"job {day} {model.ask()}")
            done.set()

        @command(public=True)
        async def ask(self) -> str:
            SEEN.append("asked")
            await self.forecast.later(3)
            return "stored"

    async with serving(app(Worker, config=TCP + config)) as (client, _):
        reply = await client.call("POST", "/worker/ask")
        assert reply.json == "stored", reply.text
        await asyncio.wait_for(done.wait(), 20)
    assert SEEN == ["asked", "made", "loaded", "job 3 42", "stopped"]


async def test_a_route_without_python_goes_through_a_lazy_service(serving, tmp_path):
    pytest.importorskip("vector2.db")
    from vector2.db import Model as Table, db, find, key

    class Entry(Table, table="lazy_entry"):
        id: int = key()
        text: str

    @repo(lazy=True)
    class Entries:
        def __init__(self) -> None:
            SEEN.append("entries")

        @db
        def every(self) -> list[Entry]:
            return find(Entry, order=Entry.id)

    @service(lazy=True)
    class Book:
        entries: Entries

        def __init__(self) -> None:
            SEEN.append("book")

        async def every(self) -> list[Entry]:
            return await self.entries.every()

    @unit
    class Pages:
        book: Book

        @query(public=True)
        async def direct(self) -> list[Entry]:
            return await self.book.every()

        @query(public=True)
        async def through(self) -> int:
            return len(await self.book.every())

    config = f'[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/pages.db"\n'
    one = App(Pages, provide=[Book, Entries], config=TCP + config)
    await make_tables(one, tmp_path)
    async with serving(App(Pages, provide=[Book, Entries], config=TCP + config)) as (client, _):
        # It needs no object, so none is made.
        reply = await client.call("GET", "/pages/direct")
        assert reply.json == [] and SEEN == [], reply.text
        assert (await client.call("GET", "/pages/through")).json == 0
        assert SEEN == ["entries", "book"]


async def test_an_object_with_slots_is_empty_again_after_a_failure(serving):
    @service(lazy=True)
    class Slim:
        __slots__ = ("early", "whole")
        tries = 0

        def __init__(self) -> None:
            assert not hasattr(self, "early")
            self.early = True
            Slim.tries += 1
            if Slim.tries == 1:
                raise OSError("first try")
            self.whole = True

    @unit
    class Uses:
        slim: Slim

        @query(public=True)
        def one(self) -> bool:
            return self.slim.whole

    async with serving(app(Uses, provide=[Slim])) as (client, _):
        assert (await client.call("GET", "/uses/one")).status == 503
        await asyncio.sleep(1.1)
        assert (await client.call("GET", "/uses/one")).json is True


def test_check_says_when_the_mark_has_no_effect(tmp_path):
    (tmp_path / "vector.toml").write_text("[server]\nhttp_tcp = true\n")
    (tmp_path / "app.py").write_text(
        "from vector2 import App, on_start, query, service, unit\n@service(lazy=True)\nclass Model: ...\n@unit\nclass A:\n"
        "    model: Model\n    @on_start\n    async def warm(self) -> None: ...\n    @query(public=True)\n"
        "    def one(self) -> int: return 1\napp = App(A)\n")
    said = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True)
    text = said.stdout + said.stderr
    assert said.returncode == 0 and "Model" in text and "because A may use it there" in text, text


async def test_who_may_not_call_makes_nothing(serving):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/doors/closed")).status == 401
        assert SEEN == []
        assert (await client.call("GET", "/doors/closed", headers=client.bearer("ann"))).json == 42


async def test_many_first_calls_make_one(serving):
    P.Model.wait = 0.3
    async with serving(app()) as (client, _):
        paths = ["later", "plain", "live"] * 5
        replies = await asyncio.gather(*(client.call("GET", f"/doors/{path}") for path in paths))
        assert {reply.text.strip() for reply in replies} == {"42"}
    assert SEEN == ["made", "loaded", "stopped"]


async def test_a_call_that_goes_away_does_not_stop_the_making(serving):
    P.Model.wait = 1.5
    config = TCP + "[limits]\nrequest_deadline = 0.5\n"
    async with serving(app(config=config)) as (client, _):
        assert (await client.call("GET", "/doors/later")).status == 504
        await asyncio.sleep(1.5)
        assert SEEN == ["made", "loaded"]
        assert (await client.call("GET", "/doors/later")).json == 42


async def test_a_failure_is_503_with_a_pause_and_then_a_new_try(serving, caplog):
    P.Model.fails = 1
    async with serving(app()) as (client, _):
        with caplog.at_level(logging.ERROR, "vector2"):
            first = await client.call("GET", "/doors/later")
        assert first.status == 503 and first.headers["retry-after"] == "1", first
        assert "Model" not in first.text and "model file" not in first.text
        assert "Model has lazy=True and could not be made" in caplog.text and "no model file" in caplog.text
        # In the pause nobody tries.
        assert (await client.call("GET", "/doors/plain")).status == 503
        assert SEEN == ["made"]
        await asyncio.sleep(1.1)
        assert (await client.call("GET", "/doors/later")).json == 42
    assert SEEN == ["made", "made", "loaded", "stopped"]


async def test_a_stop_while_it_is_made(serving):
    P.Model.wait = 30
    async with serving(app()) as (client, _):
        call = asyncio.create_task(client.call("GET", "/doors/later"))
        while SEEN != ["made"]:
            await asyncio.sleep(0.01)
    await asyncio.gather(call, return_exceptions=True)
    # It never was whole, so it is not stopped.
    assert SEEN == ["made"]


async def test_lazy_ones_that_need_each_other_come_in_order(serving):
    @repo(lazy=True)
    class Rows:
        def __init__(self) -> None:
            SEEN.append("rows")

        def count(self) -> int:
            return 7

    @provider(lazy=True)
    class Index:
        rows: Rows

        def __init__(self) -> None:
            SEEN.append("index")

        @on_start
        async def build(self) -> None:
            # What it holds is whole by now.
            SEEN.append(f"index of {self.rows.count()}")

    @service(lazy=True)
    class Search:
        def __init__(self, index: Index) -> None:
            SEEN.append("search")
            self.index = index

    @unit
    class Find:
        search: Search

        @query(public=True)
        def all(self) -> int:
            return self.search.index.rows.count()

    async with serving(app(Find, provide=[Rows, Index, Search])) as (client, _):
        assert SEEN == []
        assert (await client.call("GET", "/find/all")).json == 7
    assert SEEN == ["rows", "index", "index of 7", "search"]


@dataclass
class Note:
    text: str


async def test_on_success_and_on_error_wait_too(serving):
    done = asyncio.Event()

    @unit
    class Notes:
        @query(public=True)
        async def good(self) -> Note:
            return Note("good")

        @query(public=True)
        async def bad(self) -> Note:
            raise Conflict("bad")

    @unit
    class After:
        model: P.Model

        @on_success(Notes.good)
        async def told(self, note: Note) -> None:
            SEEN.append(f"after {self.model.ask()}")
            done.set()

        @on_error(Conflict)
        async def mended(self, error: Conflict) -> Exception:
            return NotFound(f"mended {self.model.ask()}")

    for path, status in [("good", 200), ("bad", 404)]:
        SEEN.clear()
        async with serving(app(Notes, After)) as (client, _):
            reply = await client.call("GET", f"/notes/{path}")
            assert reply.status == status, reply.text
            if path == "good":
                await asyncio.wait_for(done.wait(), 5)
                assert SEEN[-1] == "after 42"
            else:
                assert "mended 42" in reply.text
        assert SEEN[:2] == ["made", "loaded"]


@guard
class Clever:
    model: "P.Model"

    def allow(self, call: Call) -> bool:
        return self.model.ask() == 42


async def test_what_a_guard_uses_is_there_at_the_start(serving):
    @unit(guards=(Clever,))
    class Guarded:
        @query(public=True)
        async def one(self) -> int:
            return 1

    async with serving(app(Guarded)) as (client, _):
        assert SEEN == ["made", "loaded"]
        assert (await client.call("GET", "/guarded/one")).json == 1


def test_wrong_marks_say_what_to_do():
    def makes() -> Note: ...
    with pytest.raises(StartupError, match="lazy=True goes on a class"):
        app(P.Doors, provide=[provider(lazy=True)(makes)])

    class Each: ...
    with pytest.raises(StartupError, match="does not go with scope='request'"):
        app(P.Doors, provide=[provider(lazy=True, scope="request")(Each)])


async def test_a_new_with_arguments_is_refused(serving):
    @service(lazy=True)
    class Odd:
        def __new__(cls, size: int): ...

    @unit
    class Uses:
        odd: Odd

        @query(public=True)
        def one(self) -> int:
            return 1

    with pytest.raises(StartupError, match="Write __init__ in its"):
        async with serving(app(Uses, provide=[Odd])):
            pass
