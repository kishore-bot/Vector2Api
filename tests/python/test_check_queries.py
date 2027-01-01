"""`vector2 check` warns of a `@query` that calls a `@db` function that writes, and
stays silent when it cannot tell surely.

Needs the module `db`."""

import importlib.util
import subprocess
import sys

import pytest

pytest.importorskip("vector2.db")

from conftest import make_tables  # noqa: E402
from vector2 import command, query, service, unit  # noqa: E402
from vector2.db import Model, add, db, get, key  # noqa: E402
from vector2.db import query_check  # noqa: E402


class Seen(Model, table="check_query_seen"):
    id: int = key()
    text: str


@service
class Store:
    @db
    def put(self, text: str) -> Seen:
        return add(Seen(text=text))

    @db
    def one(self, id: int) -> Seen:
        return get(Seen, id)


@service
class Through:
    store: Store

    async def always(self) -> None:
        await self.store.put("x")

    async def sometimes(self, write: bool) -> None:
        if write:
            await self.store.put("x")

    async def after_a_way_out(self, write: bool) -> None:
        if not write:
            return
        await self.store.put("x")


@unit
class Writes:
    store: Store
    through: Through

    @db
    def mine(self) -> Seen:
        return add(Seen(text="y"))

    @query(public=True)
    async def own(self) -> int:
        await self.mine()
        return 1

    @query(public=True)
    async def by_attribute(self, save: bool = False) -> int:
        if save:
            await self.store.put("x")
        return 1

    @query(public=True)
    async def through_a_service(self) -> int:
        await self.through.always()
        return 1


@unit
class Reads:
    store: Store
    through: Through

    @query(public=True)
    async def one(self) -> int:
        await self.store.one(1)
        await self.through.sometimes(False)
        await self.through.after_a_way_out(False)

        async def later() -> None:
            await self.store.put("never called")

        return 1

    @command(public=True)
    async def put(self) -> int:
        await self.store.put("x")
        return 1


def test_a_query_that_writes_is_told_with_its_file_and_line():
    found = query_check.check([Writes])
    lines = open(__file__, encoding="utf-8").read().splitlines()
    told = sorted((lines[line - 1].strip(), text.split(" and calls ")[1].split(",")[0]) for _, line, text in found)
    assert told == [
        ('await self.mine()', "Writes.mine"),
        ('await self.store.put("x")', "Store.put"),
        ("await self.through.always()", "Store.put"),
    ], found
    assert all(file == __file__ for file, _, _ in found)


def test_a_read_a_command_and_a_write_that_may_not_happen_are_silent():
    assert query_check.check([Reads, Store, Through]) == []


APP = """
from vector2 import App, query, unit
from vector2.db import Model, add, db, key


class Line(Model, table="check_query_line"):
    id: int = key()
    text: str


@unit(path="/lines")
class Lines:
    @db
    def put(self) -> Line:
        return add(Line(text="x"))

    @query(public=True)
    async def handed_on(self) -> Line:
        return await self.put()

    @query(public=True)
    async def counted(self) -> int:
        await self.put()
        return 1


app = App(Lines)
"""


def load(folder):
    spec = importlib.util.spec_from_file_location(f"queries_app_{len(sys.modules)}", folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module.app


async def test_such_a_query_really_gets_500_and_check_says_it(serving, tmp_path, monkeypatch):
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "vector.toml").write_text(
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/lines.db"\n', encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True,
                          timeout=120)
    said = [line for line in (done.stdout + done.stderr).splitlines() if "which writes: a query only reads" in line]
    assert len(said) == 2 and "Lines.handed_on is a @query and calls Lines.put" in done.stderr, done.stdout + done.stderr
    assert done.returncode == 0, done.stderr
    monkeypatch.chdir(tmp_path)
    await make_tables(load(tmp_path), tmp_path)
    async with serving(load(tmp_path)) as (client, _):
        for path in ("/lines/handed-on", "/lines/counted"):
            found = await client.call("GET", path)
            assert found.status == 500, (path, found.status, found.text)
