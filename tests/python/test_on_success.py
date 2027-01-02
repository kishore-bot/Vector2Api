"""`@on_success(route)`: runs when the route has answered, with what it asks for
by type. It cannot change the answer, and its errors are only logged.

Needs the modules db and sqlite; the database is a new file in the folder of the
test."""

import asyncio
import json
import os
import subprocess
import sys
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from conftest import make_tables
from vector2 import (
    App, Call, Caller, Feature, Inject, command, on_success, provider, query, repo, service, stream, unit,
)
from vector2.errors import Conflict, StartupError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key  # noqa: E402

HEARD: list = []
GATE: dict = {}


class Note(Model):
    id: int = key()
    text: str


class Seen(Model):
    id: int = key()
    text: str


@dataclass
class NoteOut:
    id: int
    text: str


@provider
class Clock:
    def now(self) -> str:
        return "noon"


@repo
class Notes:
    @db
    def put(self, text: str) -> Note:
        return add(Note(text=text))

    @db
    def seen(self, text: str) -> Seen:
        return add(Seen(text=text))

    @db
    def all(self) -> list[Seen]:
        return find(Seen, order=Seen.id, limit=100)


@unit(path="/notes")
class Api:
    notes: Notes

    @command(path="/", public=True)
    async def add(self, text: str) -> NoteOut:
        if text == "taken":
            raise Conflict("taken")
        return await self.notes.put(text)

    @command(path="/once", allow="w", once=True)
    async def once(self, text: str) -> NoteOut:
        return await self.notes.put(text)

    @command(path="/own", allow="w")
    async def own(self) -> str:
        return "own"

    @query(path="/direct", public=True)
    async def direct(self) -> list[Seen]:
        return await self.notes.all()


@service
class Follow:
    notes: Notes

    @on_success(Api.add)
    async def added(self, note: Note, call: Call, caller: Caller | None, clock: Inject[Clock]) -> None:
        if note.text == "slow":
            await GATE["open"].wait()
        if note.text == "broken":
            raise ValueError("inside the follower")
        # A write of its own, after the request has committed.
        await self.notes.seen(note.text)
        HEARD.append((note.text, call.path, caller, clock.now()))

    @on_success(Api.once)
    async def once(self, note: NoteOut | Note) -> None:
        HEARD.append(("once", note.text))

    @on_success(Api.own)
    async def own(self, answer: str, caller: Caller) -> None:
        HEARD.append((answer, caller.user_id))

    @on_success(Api.direct)
    async def read(self, rows: list[Seen]) -> None:
        HEARD.append(("read", len(rows)))


TOKENS = {"one": Caller("acme", "u1", ("w",))}


def _config(folder) -> str:
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/on_success_test.db"\n'
    )


async def _app(folder, *units, **options) -> App:
    options.setdefault("tokens", TOKENS)
    options.setdefault("provide", [Follow])
    await make_tables(App(*units, config=_config(folder), **options), folder)
    return App(*units, config=_config(folder), **options)


async def _until(count):
    async with asyncio.timeout(5):
        while len(HEARD) < count:
            await asyncio.sleep(0.01)


@pytest.fixture(autouse=True)
def _fresh():
    HEARD.clear()


async def test_it_runs_after_the_commit_with_what_it_asks_for(tmp_path, serving):
    app = await _app(tmp_path, Api)
    async with serving(app) as (client, _):
        reply = await client.call("POST", "/notes?text=a")
        await _until(1)
        await client.call("POST", "/notes?text=b", headers={"authorization": "Bearer one"})
        await _until(2)
        # The follower commits when it ends, which is a moment after it noted "b".
        async with asyncio.timeout(5):
            while len((stored := await client.call("GET", "/notes/direct")).json) < 2:
                await asyncio.sleep(0.01)
            while ("read", 2) not in HEARD:
                await asyncio.sleep(0.01)
    assert (reply.status, reply.json["text"]) == (200, "a")
    assert HEARD[0] == ("a", "/notes", None, "noon")
    # A public route reads no token, so there is no caller.
    assert HEARD[1][2] is None
    assert [one["text"] for one in stored.json] == ["a", "b"]


async def test_the_client_does_not_wait_and_its_error_changes_nothing(tmp_path, serving, caplog):
    GATE["open"] = asyncio.Event()
    app = await _app(tmp_path, Api)
    async with serving(app) as (client, _):
        slow = await asyncio.wait_for(client.call("POST", "/notes?text=slow"), 3)
        assert slow.status == 200 and not HEARD
        GATE["open"].set()
        await _until(1)
        broken = await client.call("POST", "/notes?text=broken")
        refused = await client.call("POST", "/notes?text=taken")
        async with asyncio.timeout(5):
            while not any("Follow.added failed" in record.message for record in caplog.records):
                await asyncio.sleep(0.01)
    assert (broken.status, refused.status) == (200, 409)
    assert [one[0] for one in HEARD] == ["slow"]


async def test_once_is_heard_at_the_first_run_only(tmp_path, serving):
    app = await _app(tmp_path, Api)
    sent = {"authorization": "Bearer one", "idempotency-key": "k"}
    async with serving(app) as (client, _):
        first = await client.call("POST", "/notes/once?text=a", headers=sent)
        again = await client.call("POST", "/notes/once?text=a", headers=sent)
        await client.call("POST", "/notes/own", headers={"authorization": "Bearer one"})
        await _until(2)
    assert first.body == again.body and HEARD == [("once", "a"), ("own", "u1")]


async def test_the_stop_waits_for_what_runs(tmp_path, serving):
    GATE["open"] = asyncio.Event()
    app = await _app(tmp_path, Api)
    async with serving(app) as (client, _):
        await client.call("POST", "/notes?text=slow")
        asyncio.get_running_loop().call_later(0.2, GATE["open"].set)
    assert [one[0] for one in HEARD] == ["slow"]


def test_explain_says_why_the_route_needs_python(tmp_path):
    (tmp_path / "vector.toml").write_text(_config(tmp_path), encoding="utf-8")
    (tmp_path / "app.py").write_text(
        f"import sys\nsys.path.insert(0, {os.path.dirname(__file__)!r})\n"
        "from vector2 import App\nfrom test_on_success import Api, Follow, TOKENS\n"
        "app = App(Api, provide=[Follow], tokens=TOKENS)\n",
        encoding="utf-8",
    )
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "explain", "--json"], cwd=tmp_path, capture_output=True, text=True, timeout=60
    )
    assert done.returncode == 0, done.stderr
    notes = [note for route in json.loads(done.stdout)["routes"] if route["handler"].endswith("Api.direct")
             for note in route["notes"]]
    assert any("@on_success" in note for note in notes), notes


def test_a_wrong_on_success_stops_the_start():
    @unit
    class Other:
        @stream(public=True)
        async def live(self) -> AsyncIterator[str]:
            yield "a"

        @query(public=True)
        async def one(self) -> int:
            return 1

    async def nothing(self) -> None: ...

    @service
    class Unknown:
        @on_success(nothing)
        async def go(self, answer: int) -> None: ...

    @service
    class Live:
        @on_success(Other.live)
        async def go(self, answer: str) -> None: ...

    @service
    class Needs:
        @on_success(Other.one)
        async def go(self, answer: int, caller: Caller) -> None: ...

    @service
    class Sync:
        @on_success(Other.one)
        def go(self, answer: int) -> None: ...

    @service
    class Wrong:
        @on_success(Other.one)
        async def go(self, answer: int, size: int) -> None: ...

    config = "[server]\nhttp_tcp = true\n"
    for heard, words in [
        (Unknown, "a route of this app"), (Live, "stream or a session"), (Needs, "public route"),
        (Sync, "async def"), (Wrong, "Inject"),
    ]:
        with pytest.raises(StartupError, match=words):
            App(Other, provide=[heard], config=config)


def test_a_service_that_nobody_names_is_said(caplog):
    App(Api, config='[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\n'
        'name = ":memory:"\n', tokens=TOKENS)
    assert any("Follow.added is marked @on_success" in record.message for record in caplog.records)


def test_a_method_of_a_feature_hears_only_of_its_feature(tmp_path):
    (tmp_path / "shop").mkdir()
    (tmp_path / "bill").mkdir()
    (tmp_path / "shop" / "__init__.py").write_text(
        "from vector2 import Feature\nfrom shop.api import Shop\n\nfeature = Feature(Shop)\n", encoding="utf-8"
    )
    (tmp_path / "shop" / "api.py").write_text(
        "from vector2 import query, unit\n\n\n@unit\nclass Shop:\n    @query(public=True)\n"
        "    async def one(self) -> int:\n        return 1\n",
        encoding="utf-8",
    )
    (tmp_path / "bill" / "__init__.py").write_text(
        "from shop.api import Shop\nfrom vector2 import Feature, on_success, service\n\n\n@service\nclass Bill:\n"
        "    @on_success(Shop.one)\n    async def go(self, answer: int) -> None:\n        pass\n\n\n"
        "feature = Feature(Bill)\n",
        encoding="utf-8",
    )
    sys.path.insert(0, str(tmp_path))
    try:
        import bill
        import shop

        with pytest.raises(StartupError, match="another feature"):
            App(shop.feature, bill.feature, config="[server]\nhttp_tcp = true\n")
    finally:
        sys.path.remove(str(tmp_path))
        sys.modules.pop("shop", None)
        sys.modules.pop("shop.api", None)
        sys.modules.pop("bill", None)


def test_a_route_with_a_step_of_a_module_cannot_be_heard():
    if not os.environ.get("VECTOR2_TEST_DOOR"):
        pytest.skip("VECTOR2_TEST_DOOR is not set")

    @dataclass(frozen=True)
    class Options:
        allow: str | None = None

    def held(route):
        setattr(route, "__vector_door__", ("door", Options()))
        return route

    @unit
    class Paid:
        @held
        @query(public=True)
        async def one(self) -> int:
            return 1

    @service
    class Hears:
        @on_success(Paid.one)
        async def go(self, answer: int) -> None: ...

    with pytest.raises(StartupError, match="step of a module"):
        App(Paid, provide=[Hears], config='[server]\nhttp_tcp = true\n[modules]\nuse = ["door"]\n')
