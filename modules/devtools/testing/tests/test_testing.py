"""The test client on a whole app. Needs the modules `testing` and `sqlite`
installed (tests/fixtures.sh does that)."""

import asyncio
import importlib.util
import sys

import pytest

from vector2 import errors
from vector2.testing import Blocking, Client, _databases, caller

APP = '''
from dataclasses import dataclass

from vector2 import App, Caller, command, query, unit
from vector2.db import Model, add, db, find, key


class Note(Model, tenant=True):
    id: int = key()
    tenant_id: str
    text: str


@dataclass
class New:
    text: str


class Clock:
    def now(self) -> str:
        return "real"


@unit(path="/")
class Notes:
    clock: Clock

    @db
    def add_one(self, text: str) -> Note:
        return add(Note(text=text))

    @db
    def all(self) -> list[Note]:
        return find(Note)

    @command(path="/notes", allow="notes:write")
    async def write(self, new: New) -> Note:
        return await self.add_one(new.text)

    @query(path="/notes")
    async def read(self) -> list[Note]:
        return await self.all()

    @query(path="/time", public=True)
    async def time(self) -> str:
        return self.clock.now()


def make(**more):
    # Closed routes need somebody who says who calls; an app has a module for it.
    return App(Notes, provide=[Clock], tokens={"none": Caller("test")}, **more)
'''

SETTINGS = '[modules]\nuse = ["db", "sqlite", "testing"]\n[db]\nkind = "sqlite"\nname = "{name}"\n'


def loaded(folder, name: str = "app_test.db"):
    """The module of an app in `folder`, which reads its own vector.toml."""
    (folder / "vector.toml").write_text(SETTINGS.format(name=name), encoding="utf-8")
    (folder / "make_app.py").write_text(APP, encoding="utf-8")
    spec = importlib.util.spec_from_file_location(f"make_app_{folder.name}", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def run(coroutine):
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    return asyncio.run(coroutine, loop_factory=factory)


def test_who_may_enter_is_checked_as_for_a_request(tmp_path):
    app = loaded(tmp_path)
    writer = caller("ada", allow=["notes:write"])

    async def main():
        async with Client(app.make) as client:
            new = app.New("tea")
            with pytest.raises(errors.Unauthorized):
                await client.call(app.Notes.write, new)
            with pytest.raises(errors.Forbidden):
                await client.call(app.Notes.write, new, caller=caller("eve"))
            note = await client.call(app.Notes.write, new, caller=writer)
            assert isinstance(note, app.Note) and note.text == "tea"
            assert (await client.get("/notes")).status == 401
            assert len(await client.call(app.Notes.read, caller=writer)) == 1
            other = caller("bob", tenant="other")
            assert await client.call(app.Notes.read, caller=other) == []
            assert (await client.post("/notes", json={"text": 1}, caller=writer)).status == 422

    run(main())


def test_a_fake_takes_the_place_and_the_database_starts_empty(tmp_path):
    app = loaded(tmp_path)

    class Fixed(app.Clock):
        def now(self) -> str:
            return "fake"

    async def main():
        for _ in range(2):
            async with Client(app.make, replace=[Fixed]) as client:
                assert await client.call(app.Notes.time) == "fake"
                assert await client.call(app.Notes.read, caller=caller("ada")) == []
                writer = caller("ada", allow=["notes:write"])
                await client.call(app.Notes.write, app.New("x"), caller=writer)

    run(main())


def test_a_database_without_the_mark_is_refused_and_kept(tmp_path):
    app = loaded(tmp_path, "app.db")
    (tmp_path / "app.db").write_bytes(b"real data")

    async def main():
        async with Client(app.make):
            pass

    with pytest.raises(Exception, match="not a database for tests"):
        run(main())
    assert (tmp_path / "app.db").read_bytes() == b"real data"


def test_release_is_refused(tmp_path, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    with pytest.raises(errors.StartupError, match="testing"):
        loaded(tmp_path).make()


def test_a_body_over_the_limit_is_refused_as_for_a_request(tmp_path):
    module = loaded(tmp_path)

    async def main():
        async with Client(module.make()) as client:
            ann = caller("ann", tenant="one", allow=["notes:write"])
            assert (await client.post("/notes", json={"text": "x" * 500}, caller=ann)).status == 200
            assert (await client.post("/notes", json={"text": "x" * 5_000}, caller=ann)).status == 422
            assert (await client.post("/notes", json={"text": "x" * 3_000_000}, caller=ann)).status == 413

    run(main())


def test_a_second_app_with_modules_is_refused_and_the_first_goes_on(tmp_path):
    folders = [tmp_path / name for name in ("first", "second")]
    for folder in folders:
        folder.mkdir()
    first, second = (loaded(folder, f"{folder.name}_test.db") for folder in folders)

    async def main():
        async with Client(first.make()) as client:
            with pytest.raises(errors.StartupError, match="another app with modules"):
                async with Client(second.make()):
                    pass
            assert (await client.get("/notes", caller=caller("ann", tenant="one"))).json == []
        async with Client(second.make()) as client:
            assert (await client.get("/time")).json == "real"

    run(main())


def test_a_cancelled_call_does_not_hang_a_test_that_is_not_async(tmp_path):
    app = loaded(tmp_path)

    async def cancelled():
        raise asyncio.CancelledError

    with Blocking(Client(app.make)) as client:
        # A test that waits for ever fails instead: the loop is stopped under it.
        guard = client._loop.call_later(20, client._loop.stop)
        with pytest.raises(asyncio.CancelledError):
            client._waited(cancelled)()
        guard.cancel()
        assert client.get("/time").status == 200


def test_one_database_that_cannot_be_dropped_does_not_keep_the_others(monkeypatch):
    asked = []

    class Opened:
        def _open_modules(self):
            pass

        def _close_modules(self):
            asked.append("closed")

    async def ask(word, values, *_more):
        asked.append(values[2])
        if values[2] == "first":
            raise RuntimeError("in use")

    monkeypatch.setattr(_databases._engine, "module_ask", ask)
    databases = _databases.Databases(Opened(), fresh=True)
    databases._made = [("", "first"), ("logs", "second")]
    with pytest.raises(RuntimeError, match="in use"):
        run(databases.drop())
    assert asked == ["first", "second", "closed"]
    # What is left can be asked for again.
    assert databases._made == [("", "first")]


@pytest.mark.skipif(sys.platform != "win32", reason="only Windows has this loop")
def test_the_usual_loop_of_windows_is_refused_with_the_way_out(tmp_path):
    async def asked():
        async with Client(loaded(tmp_path).make()):
            pass

    with pytest.raises(errors.StartupError, match="loop_factory=asyncio.SelectorEventLoop"):
        asyncio.run(asked(), loop_factory=asyncio.ProactorEventLoop)
