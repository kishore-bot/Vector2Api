"""Installed vector test command with real discovery, replay and database setup."""

import json
import os
import queue
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
from test_dev import NEW_GROUP, STOP_SIGNAL, VECTOR

WINDOWS = sys.platform == "win32"
# Windows cannot signal a process in another group, so the watch test gets its own.
NEED_LINUX_DATABASE = pytest.mark.skipif(WINDOWS, reason="--database starts PostgreSQL in Linux namespaces")

def run(root, *args, status=0):
    result = subprocess.run([VECTOR, "test", *args], cwd=root, text=True,
                            capture_output=True, timeout=45)
    assert result.returncode == status, result.stdout + result.stderr
    return result.stdout + result.stderr


def test_scenario_discovery_and_mark_selection(tmp_path):
    (tmp_path / "scenario_orders.py").write_text('''
import pytest
from vector2.testing import scenario

@pytest.fixture
def number():
    return 7

@pytest.mark.contract
@pytest.mark.parametrize("other", [1, 2])
@scenario
async def check_orders(number, other):
    assert number + other > 7

@pytest.mark.integration
def test_integration():
    assert False
''')
    assert "2 passed, 1 deselected" in run(tmp_path, "--contract")
    assert "1 failed, 2 deselected" in run(tmp_path, "--integration", status=1)


def test_failure_replay(tmp_path):
    tests = tmp_path / "test_result.py"
    tests.write_text("def test_ok(): pass\ndef test_replayed(): assert False\n")
    assert "1 failed, 1 passed" in run(tmp_path, status=1)
    tests.write_text("def test_ok(): assert False\ndef test_replayed(): assert True\n")
    assert "1 passed" in run(tmp_path, "--replay")


@pytest.mark.parametrize("args", [
    ("--jobs", "17"), ("--jobs", "2", "--database"), ("--jobs", "2", "--integration"),
    ("../other.py",), ("--", "@args.txt"),
])
def test_rejects_invalid_options_before_running_tests(tmp_path, args):
    (tmp_path / "test_never.py").write_text("raise RuntimeError('must never import this')\n")
    assert "must never import this" not in run(tmp_path, *args, status=1)


@NEED_LINUX_DATABASE
def test_openapi_cases_replay_against_a_fresh_database(tmp_path):
    (tmp_path / "app.py").write_text('''
from dataclasses import dataclass
from vector2 import App, Db, Model, command, key, unit

class Note(Model):
    id: int = key()
    text: str

@dataclass
class Text:
    text: str

@unit
class Notes:
    db: Db

    @command(public=True)
    async def add(self, body: Text) -> int:
        if await self.db.count(Note) >= 2:
            raise RuntimeError("the test reused its previous database")
        return (await self.db.add(Note(text=body.text))).id

app = App(Notes)
''')
    command = ("--fuzz", "--seed", "7")
    summary = "OpenAPI seed 7. 3 checked, 0 failed, 0 without a dev caller."
    assert summary in run(tmp_path, *command)
    assert summary in run(tmp_path, *command)


@NEED_LINUX_DATABASE
def test_isolated_app_ignores_configured_database_and_cleans_up(tmp_path):
    (tmp_path / "vector.toml").write_text('''
[database]
host = "unused.example.test"
port = 1
name = "unreachable_db"
user = "vector"
''')
    (tmp_path / "app.py").write_text('''
from vector2 import App, Db, Model, key, query, unit

class Order(Model):
    id: int = key()
    name: str

@unit
class Orders:
    db: Db

    @query(public=True)
    async def total(self) -> int:
        await self.db.add(Order(name="sample"))
        return await self.db.count(Order)

app = App(Orders)
''')
    (tmp_path / "test_database_roundtrip.py").write_text('''
from pathlib import Path
from app import app
from vector2.testing import TestApp, expect, scenario

@scenario
async def isolated_data(vector_database):
    assert app._config.database is vector_database
    assert vector_database.host.startswith("/")
    Path("socket-location").write_text(vector_database.host)
    async with TestApp(app) as client:
        expect(await client.call("Orders.total")).success().equals(1)
''')
    assert "1 passed" in run(tmp_path, "--database")
    first = (tmp_path / "socket-location").read_text()
    assert not Path(first).exists()
    assert "1 passed" in run(tmp_path, "--database")
    second = (tmp_path / "socket-location").read_text()
    assert second != first and not Path(second).exists()
    assert not (tmp_path / "migrations").exists()


@NEED_LINUX_DATABASE
def test_applies_recorded_migrations_without_writing_history(tmp_path):
    from vector2.data.migrate import history
    from vector2.data.migrate.catalog import KEYS

    snapshot = {
        "columns": {"tenant": "text NOT NULL", "route": "text NOT NULL", "key": "text NOT NULL",
                    "digest": "text NOT NULL", "answer": "text", "made": "timestamp with time zone NOT NULL DEFAULT now()"},
        "rules": {"vector2_idempotency_pkey": "PRIMARY KEY (tenant, route, key)"},
        "indexes": {},
    }
    revision = {"format": 1, "version": 1, "name": "initial", "schema": {KEYS: snapshot}, "parent": "", "renames": {}}
    revision["checksum"] = history.digest(revision)
    (tmp_path / "migrations").mkdir()
    manifest = tmp_path / "migrations/0001_initial.json"
    manifest.write_text(json.dumps(revision))
    before = manifest.read_bytes()
    (tmp_path / "app.py").write_text("from vector2 import App\napp = App()\n")
    (tmp_path / "test_schema.py").write_text('''
from vector2.data.db import open_db
from vector2.testing import scenario

@scenario
async def check_history(vector_database):
    async with open_db(vector_database) as db:
        rows = await db._dicts(t"SELECT version FROM vector2_migrations")
        assert rows == [{"version": 1}]
''')
    assert "1 passed" in run(tmp_path, "--database")
    assert manifest.read_bytes() == before


def test_watch_reruns_after_source_edit(tmp_path):
    test = tmp_path / "test_edit.py"
    test.write_text("def test_first(): pass\n")
    process = subprocess.Popen([VECTOR, "test", "--watch"], cwd=tmp_path, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, creationflags=NEW_GROUP,
                               **({} if WINDOWS else {"start_new_session": True}))
    # A reader thread works the same on both systems; select() does not read pipes on Windows.
    chunks: queue.Queue[bytes] = queue.Queue()
    threading.Thread(target=lambda: [chunks.put(c) for c in iter(lambda: os.read(process.stdout.fileno(), 8192), b"")],
                     daemon=True).start()
    try:
        deadline = time.monotonic() + 12
        output = b""
        for count in (1, 2):
            while output.count(b"Waiting for Python") < count:
                left = deadline - time.monotonic()
                assert left > 0, output
                output += chunks.get(timeout=left)
            if count == 1:
                test.write_text("def test_second(): pass\ndef test_third(): pass\n")
        assert b"1 passed" in output and b"2 passed" in output
        process.send_signal(STOP_SIGNAL)
        assert process.wait(timeout=5) == 130
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=5)
        process.stdout.close()


@pytest.mark.skipif(not WINDOWS, reason="the Windows wording of the Linux-only database")
def test_database_says_it_needs_linux_on_windows(tmp_path):
    (tmp_path / "test_never.py").write_text("def test_never(): pass\n")
    output = run(tmp_path, "--database", status=1)
    assert "needs Linux" in output and "Traceback" not in output


@pytest.mark.parametrize(
    ("toml", "given", "found"),
    [
        ('[server]\nloop = "asyncio"\n', None, "asyncio"),
        ('[server]\nloop = "asyncio"\n[flavors.dev.server]\nloop = "uvloop"\n', None, "uvloop"),
        ('[server]\nloop = "asyncio"\n', "uvloop", "uvloop"),
        ("[server]\nport = 1\n", None, None),
        ("[server\n", None, None),
    ],
)
def test_the_test_worker_follows_the_loop_setting(tmp_path, monkeypatch, toml, given, found):
    from vector2.cli.test_worker import follow_the_loop_setting

    (tmp_path / "vector.toml").write_text(toml)
    monkeypatch.setenv("VECTOR_LOOP", given or "")  # recorded, so the worker's change is undone
    if given is None:
        monkeypatch.delenv("VECTOR_LOOP")
    follow_the_loop_setting(str(tmp_path / "app.py"))
    assert os.environ.get("VECTOR_LOOP") == found
