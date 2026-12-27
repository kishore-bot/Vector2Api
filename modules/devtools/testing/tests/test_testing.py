"""The test client on a whole app. Needs the modules `testing` and `sqlite`
installed (tests/fixtures.sh does that)."""

import asyncio
import importlib.util
import sys

import pytest

from vector2 import errors
from vector2.testing import Client, caller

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
            assert (await client.post("/notes", json={"text": 1}, caller=writer)).status >= 400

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
