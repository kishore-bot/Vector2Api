"""`@command(lock=...)`: of all commands with one name and one tenant, one runs at
a time.

SQLite needs the switch of the `only` tests, which says that `db` and `sqlite` are
built; PostgreSQL needs VECTOR2_TEST_DB and runs the app in two processes."""

import asyncio
import atexit
import contextlib
import os
import re
import subprocess
import sys
import time

import pytest

from conftest import Client
from vector2 import App, command, query, unit
from vector2.errors import StartupError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

APP = '''import asyncio

from vector2 import App, Caller, command, repo, unit
from vector2.db import Model, add, count, db, key


class LockTask(Model, tenant=True):
    id: int = key()
    tenant_id: str
    number: int


@repo
class Marks:
    @db
    def mark(self) -> LockTask:
        return add(LockTask(number=0))


@unit(lock="tasks")
class Tasks:
    marks: Marks

    @db
    def taken(self) -> int:
        return count(LockTask)

    @db
    def put(self, number: int) -> LockTask:
        return add(LockTask(number=number))

    @command(path="/", allow="tasks:write")
    async def write(self, wait: float = 0.01) -> LockTask:
        number = await self.taken()
        await asyncio.sleep(wait)
        return await self.put(number + 1)

    @command(allow="tasks:write")
    async def direct(self) -> LockTask:
        return await self.marks.mark()

    @command(allow="tasks:write", lock=None)
    async def free(self) -> LockTask:
        return await self.marks.mark()


TOKENS = {"one": Caller("acme", "u1", ("tasks:write",)), "far": Caller("globex", "u2", ("tasks:write",))}
app = App(Tasks, tokens=TOKENS)
'''

SERVE = '''import asyncio, sys

from app import app


async def main():
    async with app.serve(port=0) as server:
        print(server.port, flush=True)
        await asyncio.to_thread(sys.stdin.read)


asyncio.run(main())
'''

SQLITE = 'kind = "sqlite"\nname = "lock_test.db"'


def _folder(tmp_path, lines: str):
    (tmp_path / "vector.toml").write_text(
        f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "{"postgres" if "postgres" in lines else "sqlite"}"]\n'
        f"[db]\n{lines}\n", encoding="utf-8"
    )
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "serve.py").write_text(SERVE, encoding="utf-8")


def _run(folder, *words, token: str | None = None):
    env = {**os.environ, "VECTOR_FLAVOR": "dev"}
    if token:
        env["VECTOR_TOKEN"] = token
    return subprocess.run([sys.executable, *words], cwd=folder, env=env, capture_output=True, text=True,
                          stdin=subprocess.DEVNULL, timeout=90)


@contextlib.contextmanager
def _process(folder):
    env = {**os.environ, "VECTOR_FLAVOR": "dev"}
    served = subprocess.Popen([sys.executable, "serve.py"], cwd=folder, env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        yield Client(int(served.stdout.readline()), timeout=30)
    finally:
        served.stdin.close()
        try:
            served.wait(20)
        except subprocess.TimeoutExpired:
            served.kill()


def _made(folder):
    done = _run(folder, "-m", "vector2", "migrate")
    assert done.returncode == 0, done.stdout + done.stderr


def _write(client, token: str = "one", wait: float = 0.01, path: str = "/tasks"):
    query_ = f"?wait={wait}" if path == "/tasks" else ""
    return client.call("POST", path + query_, headers=client.bearer(token))


def _postgres(tmp_path) -> None:
    """A database of this test alone; its name says so, as `db create` wants."""
    shared = os.environ.get("VECTOR2_TEST_DB")
    if not shared:
        pytest.skip("VECTOR2_TEST_DB is not set")
    name = f"v2_lock_{os.getpid()}_test"
    psql = ["psql", shared, "-v", "ON_ERROR_STOP=1", "-qc"]
    subprocess.run([*psql, f"create database {name}"], check=True, capture_output=True)
    atexit.register(subprocess.run, [*psql, f"drop database if exists {name} with (force)"], capture_output=True)
    _folder(tmp_path, re.sub(r'(?m)^name = "[^"]*"', f'name = "{name}"', os.environ["VECTOR2_TEST_DB_CONFIG"]))
    _made(tmp_path)


async def test_two_processes_lose_no_count_and_another_tenant_does_not_wait(tmp_path):
    _postgres(tmp_path)
    said = _run(tmp_path, "-m", "vector2", "explain", "app.py:app")
    assert "POST /tasks/direct: without Python" in said.stdout + said.stderr, said.stdout + said.stderr
    with _process(tmp_path) as one, _process(tmp_path) as two:
        replies = await asyncio.gather(*(_write(one if at % 2 else two) for at in range(30)))
        assert [reply.status for reply in replies] == [200] * 30, replies[0].body
        assert sorted(reply.json["number"] for reply in replies) == list(range(1, 31))

        # `vector2 call` is a third process: it waits for the holder too.
        held = asyncio.create_task(_write(one, wait=4.0))
        await asyncio.sleep(0.5)
        called = await asyncio.to_thread(
            _run, tmp_path, "-m", "vector2", "call", "POST", "/tasks", "--app", "app.py:app", token="one"
        )
        assert called.returncode == 0, called.stdout + called.stderr
        assert (await asyncio.wait_for(held, 0.5)).status == 200, "vector2 call answered while the lock was held"

        held = asyncio.create_task(_write(one, wait=2.0))
        await asyncio.sleep(0.5)
        # Without Python, in the other process: it waits for the holder.
        behind = asyncio.create_task(_write(two, path="/tasks/direct"))
        start = time.monotonic()
        assert (await _write(two, "far", path="/tasks/direct")).status == 200
        assert (await _write(two, path="/tasks/free")).status == 200
        assert time.monotonic() - start < 1.0
        assert not behind.done()
        assert (await behind).status == 200
        # The lock is free before the disk has written, so the one behind may hear first.
        assert (await held).status == 200

        # Clients that leave while they wait do not keep the lock.
        held = asyncio.create_task(_write(one, wait=1.0))
        await asyncio.sleep(0.3)
        gone = [two.open("POST", "/tasks", headers=two.bearer("one")) for _ in range(6)]
        await asyncio.sleep(0.3)
        for connection in gone:
            connection.close()
        assert (await held).status == 200
        start = time.monotonic()
        assert (await _write(two)).status == 200
        assert time.monotonic() - start < 3.0


async def test_sqlite_takes_the_word(tmp_path):
    _folder(tmp_path, SQLITE)
    _made(tmp_path)
    with _process(tmp_path) as client:
        replies = await asyncio.gather(*(_write(client) for _ in range(8)))
        assert sorted(reply.json["number"] for reply in replies) == list(range(1, 9))
        assert (await _write(client, path="/tasks/direct")).status == 200


@pytest.mark.parametrize("change, says", [
    ('lock=""', "1 to 64 bytes"),
    (f'lock="{"a" * 65}"', "1 to 64 bytes"),
    ("lock=7", "a fixed text"),
    ('lock="tasks-{id}"', "a fixed text"),
])
def test_a_wrong_name_is_refused(change, says):
    with pytest.raises(StartupError, match=says):
        _app_with(change)


def _app_with(change: str):
    space: dict = {}
    code = f'''from vector2 import App, command, unit

@unit
class Bad:
    @command(public=True, {change})
    async def write(self) -> None:
        pass

app = App(Bad)
'''
    exec(compile(code, "bad_lock", "exec"), space)
    return space["app"]


def test_a_query_takes_no_lock():
    @unit
    class Reads:
        @query(public=True, lock="tasks")
        async def read(self) -> None:
            pass

    with pytest.raises(StartupError, match="goes with a @command"):
        App(Reads)


def test_without_a_database_the_start_and_check_refuse(tmp_path):
    (tmp_path / "app.py").write_text(
        "from vector2 import App, command, unit\n\n\n@unit\nclass Bad:\n    @command(public=True, lock='a')\n"
        "    async def write(self) -> None:\n        pass\n\n\napp = App(Bad)\n", encoding="utf-8"
    )
    (tmp_path / "vector.toml").write_text("[server]\nhttp_tcp = true\n", encoding="utf-8")
    done = _run(tmp_path, "-m", "vector2", "check", "app.py:app", "--json")
    assert done.returncode == 1 and "lock=" in done.stdout, done.stdout + done.stderr
    served = _run(tmp_path, "-c", "import asyncio\nfrom app import app\n\n\nasync def main():\n"
                  "    async with app.serve(port=0):\n        pass\n\n\nasyncio.run(main())\n")
    assert served.returncode != 0 and "lock=" in served.stderr, served.stdout + served.stderr


def _checked(tmp_path, settings: str, code: str) -> str:
    (tmp_path / "vector.toml").write_text(settings, encoding="utf-8")
    (tmp_path / "app.py").write_text(code, encoding="utf-8")
    done = _run(tmp_path, "-m", "vector2", "check", "app.py:app", "--json")
    assert done.returncode == 1, done.stdout + done.stderr
    return done.stdout


def test_a_database_without_such_a_lock_is_refused(tmp_path):
    settings = (
        '[modules]\nuse = ["db", "mysql"]\n[db]\nkind = "mysql"\nname = "shop"\nhost = "127.0.0.1"\nuser = "shop"\n'
    )
    assert "the module mysql has no lock" in _checked(tmp_path, settings, APP)


def test_two_databases_are_refused(tmp_path):
    settings = (
        '[modules]\nuse = ["db", "sqlite"]\n[db]\n' + SQLITE + '\n[db.logs]\nkind = "sqlite"\nname = "logs.db"\n'
    )
    code = APP.replace("    @db\n    def mark(self)", '    @db("logs")\n    def mark(self)').replace(
        "        number = await self.taken()", "        await self.marks.mark()\n        number = await self.taken()"
    )
    assert "exactly one database" in _checked(tmp_path, settings, code)


async def test_once_and_lock_work_together(tmp_path):
    _folder(tmp_path, SQLITE)
    (tmp_path / "app.py").write_text(
        APP.replace('@command(path="/", allow="tasks:write")', '@command(path="/", allow="tasks:write", once=True)'),
        encoding="utf-8",
    )
    _made(tmp_path)
    with _process(tmp_path) as client:
        headers = {**client.bearer("one"), "idempotency-key": "k1"}
        first, again = await asyncio.gather(*(client.call("POST", "/tasks", headers=headers) for _ in range(2)))
        assert (first.status, again.status) == (200, 200), first.body
        assert first.body == again.body
