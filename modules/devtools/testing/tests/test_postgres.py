"""A new PostgreSQL database for each test. Needs the modules `testing` and
`postgres`, and VECTOR2_TEST_DB_CONFIG: the lines of [db] without the header, for
a server where the user may create databases (tests/fixtures.sh sets it)."""

import asyncio
import importlib.util
import os
import subprocess
import sys
import tomllib
from datetime import UTC, datetime, timedelta

import pytest

from vector2 import errors
from vector2.testing import Client

CONFIG = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
pytestmark = pytest.mark.skipif(not CONFIG, reason="VECTOR2_TEST_DB_CONFIG is not set")

APP = '''
from vector2 import App, Caller, command, query, unit
from vector2.db import Model, add, db, find, key


class Word(Model):
    id: int = key()
    text: str


@unit(path="/")
class Words:
    @db
    def add_one(self, text: str) -> Word:
        return add(Word(text=text))

    @db
    def all(self) -> list[Word]:
        return find(Word)

    @command(public=True)
    async def write(self, text: str) -> Word:
        return await self.add_one(text)

    @query(public=True)
    async def read(self) -> list[Word]:
        return await self.all()


def make(**more):
    return App(Words, tokens={"none": Caller("test")}, **more)
'''


def server() -> dict:
    return tomllib.loads(CONFIG)


def psql(statement: str, database: str | None = None) -> list[str]:
    where = server()
    command = ["psql", "-h", where["host"], "-p", str(where.get("port", 5432)), "-U", where["user"],
               "-d", database or where["name"], "-tAc", statement]
    done = subprocess.run(command, capture_output=True, text=True, check=True)
    return done.stdout.split()


def scratch() -> list[str]:
    """The test databases of this entry that are on the server now."""
    return psql(f"SELECT datname FROM pg_database WHERE datname LIKE '{server()['name'][:32]}\\_v2t\\_%'")


def loaded(folder, lines: str = CONFIG):
    settings = f'[modules]\nuse = ["db", "postgres", "testing"]\n[db]\n{lines}\n'
    (folder / "vector.toml").write_text(settings, encoding="utf-8")
    (folder / "words_app.py").write_text(APP, encoding="utf-8")
    spec = importlib.util.spec_from_file_location(f"words_app_{folder.name}", folder / "words_app.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def tables() -> list[str]:
    return psql("SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename LIKE 'word%'")


def test_each_client_has_an_empty_database_of_its_own_and_drops_it(tmp_path):
    app = loaded(tmp_path)
    before = tables()

    async def main():
        seen = set()
        for _ in range(2):
            async with Client(app.make) as client:
                made = scratch()
                assert len(made) == 1 and made[0] not in seen
                seen.add(made[0])
                assert await client.call(app.Words.read) == []
                await client.call(app.Words.write, "x")
                assert [one.text for one in await client.call(app.Words.read)] == ["x"]
                found = psql("SELECT quote_ident(tablename) FROM pg_tables WHERE schemaname = 'public' AND tablename LIKE 'word%'", made[0])
                assert psql(f"SELECT count(*) FROM {found[0]}", made[0]) == ["1"], found
                mark = psql(f"SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = '{made[0]}'")
                assert mark[:2] == ["vector2", "test"], mark
            assert scratch() == []

    asyncio.run(main())
    # Nothing was made in the database that the settings name.
    assert tables() == before


def test_it_is_dropped_when_the_test_fails_or_is_cancelled(tmp_path):
    app = loaded(tmp_path)

    async def failing():
        async with Client(app.make):
            assert len(scratch()) == 1
            raise KeyError("the test fails")

    async def inside(ready: asyncio.Event):
        async with Client(app.make) as client:
            await client.call(app.Words.write, "x")
            ready.set()
            await asyncio.sleep(60)

    async def starting():
        async with Client(app.make):
            await asyncio.sleep(60)

    async def main():
        with pytest.raises(KeyError):
            await failing()
        assert scratch() == []
        ready = asyncio.Event()
        task = asyncio.create_task(inside(ready))
        await ready.wait()
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        assert scratch() == []
        # Cancelled at every moment of the start.
        for delay in (0, 0.001, 0.01, 0.03, 0.06, 0.1, 0.2):
            task = asyncio.create_task(starting())
            await asyncio.sleep(delay)
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
            assert scratch() == [], delay

    asyncio.run(main())


SIDE = '''
import asyncio, importlib.util, sys
from vector2.testing import Client

spec = importlib.util.spec_from_file_location("words_side", sys.argv[1])
app = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = app
spec.loader.exec_module(app)

async def main():
    async with Client(app.make) as client:
        await client.call(app.Words.write, sys.argv[2])
        await asyncio.sleep(1)
        assert [one.text for one in await client.call(app.Words.read)] == [sys.argv[2]]

asyncio.run(main())
'''


def test_tests_side_by_side_do_not_see_each_other(tmp_path):
    loaded(tmp_path)
    (tmp_path / "side.py").write_text(SIDE, encoding="utf-8")
    runs = [
        subprocess.Popen([sys.executable, str(tmp_path / "side.py"), str(tmp_path / "words_app.py"), str(number)])
        for number in range(4)
    ]
    assert [run.wait(timeout=120) for run in runs] == [0, 0, 0, 0]
    assert scratch() == []


def test_an_old_leftover_with_the_mark_goes_and_a_new_one_or_an_unmarked_one_stays(tmp_path):
    app = loaded(tmp_path)
    stem = server()["name"][:32]
    old, new, plain = f"{stem}_v2t_old", f"{stem}_v2t_new", f"{stem}_v2t_plain"
    now = int(psql("SELECT extract(epoch FROM now())::bigint")[0])
    try:
        for name in (old, new, plain):
            psql(f'CREATE DATABASE "{name}"')
        psql(f"COMMENT ON DATABASE \"{old}\" IS 'vector2 test {now - 2 * 86400}'")
        psql(f"COMMENT ON DATABASE \"{new}\" IS 'vector2 test {now - 3600}'")

        async def main():
            async with Client(app.make):
                pass

        asyncio.run(main())
        assert sorted(scratch()) == sorted([new, plain])
    finally:
        for name in (old, new, plain):
            psql(f'DROP DATABASE IF EXISTS "{name}"')


def test_fresh_false_uses_the_database_of_the_settings(tmp_path):
    app = loaded(tmp_path)

    async def main():
        async with Client(app.make, fresh=False):
            assert scratch() == []

    asyncio.run(main())


def test_a_user_who_may_not_create_databases_is_told_what_to_do(tmp_path):
    where = server()
    user = f"v2_no_create_{os.getpid()}"
    psql(f"CREATE ROLE {user} LOGIN")
    try:
        lines = "\n".join(line for line in CONFIG.splitlines() if not line.startswith("user"))
        app = loaded(tmp_path, f'{lines}\nuser = "{user}"')

        async def main():
            async with Client(app.make):
                pass

        with pytest.raises(errors.VectorError, match=f'ALTER ROLE "{user}" CREATEDB'):
            asyncio.run(main())
        assert scratch() == []
    finally:
        psql(f"DROP ROLE {user}")
    assert where["user"] != user


def test_a_database_without_test_in_its_name_is_refused(tmp_path):
    lines = "\n".join(line for line in CONFIG.splitlines() if not line.startswith("name"))
    app = loaded(tmp_path, f'{lines}\nname = "postgres"')

    async def main():
        async with Client(app.make):
            pass

    with pytest.raises(Exception, match="not marked for tests"):
        asyncio.run(main())


JOBS_APP = '''
from vector2 import App, Caller, command, unit
from vector2.jobs import job

RAN: list = []


@unit(path="/")
class Work:
    @job(retries=0)
    async def note(self, text: str) -> None:
        RAN.append(text)

    @command(public=True)
    async def put(self, text: str) -> str:
        return await self.note.later(text)


def make(**more):
    return App(Work, tokens={"none": Caller("test")}, **more)
'''


def test_the_tables_of_modules_are_made_and_every_entry_gets_its_own(tmp_path, tmp_path_factory, monkeypatch):
    # A folder of its own for what is there only for a moment: another run of the tests
    # on this computer uses the common one too.
    passing = tmp_path_factory.mktemp("passing")
    monkeypatch.setenv("TMPDIR", str(passing))
    second = "\n".join(CONFIG.splitlines())
    settings = f'[modules]\nuse = ["db", "postgres", "testing", "jobs"]\n[db]\n{CONFIG}\n[db.logs]\n{second}\n'
    (tmp_path / "vector.toml").write_text(settings, encoding="utf-8")
    (tmp_path / "work_app.py").write_text(JOBS_APP, encoding="utf-8")
    spec = importlib.util.spec_from_file_location("work_app", tmp_path / "work_app.py")
    app = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = app
    spec.loader.exec_module(app)

    async def main():
        async with Client(app.make) as client:
            assert len(scratch()) == 2
            await client.call(app.Work.put, "tea")
            assert [one.name for one in await client.sent.jobs()] == ["Work.note"]
            assert [one.outcome for one in await client.run_jobs()] == ["done"]
            assert app.RAN == ["tea"]
        assert scratch() == []

    asyncio.run(main())
    # The project got no file of a migration.
    assert sorted(one.name for one in tmp_path.iterdir() if one.name != "__pycache__") == ["vector.toml", "work_app.py"]
    assert not [one.name for one in passing.iterdir() if one.name.startswith("v2-test-tables-")]


TIME_APP = '''
from datetime import datetime

from vector2 import App, Caller, command, unit
from vector2.db import Model, add, db, key, now
from vector2.jobs import job

RAN: list = []


class Stamp(Model):
    id: int = key()
    text: str
    made: datetime = now()


@unit(path="/")
class Times:
    @db
    def add_one(self, text: str) -> Stamp:
        return add(Stamp(text=text))

    @command(public=True)
    async def write(self, text: str) -> Stamp:
        return await self.add_one(text)

    @job(every="1h")
    async def hourly(self) -> None:
        RAN.append("hourly")


def make(**more):
    return App(Times, tokens={"none": Caller("test")}, **more)
'''


def test_schedules_and_made_times_follow_the_clock_on_postgres(tmp_path):
    settings = f'[modules]\nuse = ["db", "postgres", "testing", "jobs"]\n[db]\n{CONFIG}\n'
    (tmp_path / "vector.toml").write_text(settings, encoding="utf-8")
    (tmp_path / "time_app.py").write_text(TIME_APP, encoding="utf-8")
    spec = importlib.util.spec_from_file_location("time_app", tmp_path / "time_app.py")
    app = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = app
    spec.loader.exec_module(app)

    async def main():
        async with Client(app.make) as client:
            await client.run_jobs()
            client.clock.move(hours=2)
            assert [one.name for one in await client.run_jobs()] == ["Times.hourly"]
            client.clock.move(hours=2)
            assert [one.name for one in await client.run_jobs()] == ["Times.hourly"]
            made = (await client.call(app.Times.write, "x")).made
            assert timedelta(hours=3) < made - datetime.now(UTC) < timedelta(hours=5), made

    asyncio.run(main())
