"""A request that is cancelled at any point of its first or later `@db` call leaves
no transaction open and loses no connection, on a real database.

Needs the modules db and sqlite (the switch of the `only` tests says they are
built); PostgreSQL needs VECTOR2_TEST_DB_CONFIG too."""

import asyncio
import atexit
import contextlib
import os
import re
import subprocess
import sys
import uuid

import pytest

from conftest import make_tables
from vector2 import App, Caller, command, unit
from vector2.errors import VectorError

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, context, db, find, key, lock  # noqa: E402


class CancelNote(Model, tenant=True):
    id: int = key()
    tenant_id: str
    text: str


@unit
class Notes:
    @db
    def put(self, text: str) -> CancelNote:
        return add(CancelNote(text=text))

    @db
    def of(self, text: str) -> list[CancelNote]:
        return find(CancelNote, where=CancelNote.text == text, limit=10)

    @command(allow="notes:write")
    async def write(self) -> None:
        await self.put("route")
        await self.of("route")


TOKENS = {"one": Caller("acme", "u1", ("notes:write",))}


def _sqlite(tmp_path) -> str:
    return f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/cancel_test.db"\n'


def _postgres() -> str:
    """A database of this test alone, with its tables made at the start."""
    shared, lines = os.environ.get("VECTOR2_TEST_DB"), os.environ.get("VECTOR2_TEST_DB_CONFIG")
    if not shared or not lines:
        pytest.skip("VECTOR2_TEST_DB is not set")
    name = f"v2_cancel_{os.getpid()}_{uuid.uuid4().hex[:8]}_test"
    psql = ["psql", shared, "-v", "ON_ERROR_STOP=1", "-qc"]
    subprocess.run([*psql, f"create database {name}"], check=True, capture_output=True)
    atexit.register(subprocess.run, [*psql, f"drop database if exists {name} with (force)"], capture_output=True)
    lines = re.sub(r'(?m)^name = "[^"]*"', f'name = "{name}"', lines)
    return f"[db]\n{lines}\n"


def _migrate(folder, config: str) -> None:
    """The tables, made as `vector2 migrate` makes them for this app."""
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(
        f"import sys\n\nsys.path.insert(0, {os.path.dirname(__file__)!r})\n"
        "from test_cancel_db import TOKENS, Notes\nfrom vector2 import App\n\napp = App(Notes, tokens=TOKENS)\n",
        encoding="utf-8",
    )
    done = subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, capture_output=True, text=True)
    assert done.returncode == 0, done.stdout + done.stderr


async def _twice(notes: Notes, text: str, named: str | None) -> None:
    async with context.around("acme", True, None):
        if named is not None:
            lock.scope(named)
        await notes.put(text)
        await notes.put(text)


@pytest.mark.parametrize("database", ["sqlite", "postgres"])
@pytest.mark.parametrize("named", [None, "one-at-a-time"])
async def test_a_cancel_at_any_point_leaves_nothing_open(serving, tmp_path, database, named) -> None:
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "%s"]\n' % database
    config += _sqlite(tmp_path) if database == "sqlite" else _postgres()
    if database == "sqlite":
        await make_tables(App(Notes, tokens=TOKENS, config=config), tmp_path)
    else:
        _migrate(tmp_path, config)
    run = uuid.uuid4().hex
    async with serving(App(Notes, tokens=TOKENS, config=config)) as (client, _):
        # The command by its route: a request with nothing to stack (`Steps.plain`).
        assert (await client.call("POST", "/notes/write", headers=client.bearer("one"))).status == 200
        notes = Notes()
        cancelled = 0
        for step in range(150):
            text = f"{run}-{step}"
            task = asyncio.create_task(_twice(notes, text, named))
            # First turns of the loop, then short waits, so that the database thread moves.
            if step < 30:
                for _ in range(step):
                    await asyncio.sleep(0)
            else:
                await asyncio.sleep((step - 30) * 0.00005)
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task
            cancelled += task.cancelled()
            # One writer and one lock: what stayed open would stop this.
            async with asyncio.timeout(10):
                await _twice(notes, f"{text}-next", named)
            async with context.around("acme", False, None):
                # All of the transaction or nothing of it.
                assert len(await notes.of(text)) in (0, 2)
                assert len(await notes.of(f"{text}-next")) == 2
        assert cancelled > 0


async def test_a_second_writer_under_its_caller_is_refused_and_runs_nothing(serving, tmp_path) -> None:
    """SQLite has one writer: the real answer of `db.first/1`."""
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n' + _sqlite(tmp_path)
    await make_tables(App(Notes, tokens=TOKENS, config=config), tmp_path)
    async with serving(App(Notes, tokens=TOKENS, config=config)):
        notes = Notes()
        async with context.around("acme", True, None):
            await notes.put("outer")
            with pytest.raises(VectorError, match="before your first write"):
                async with context.around("acme", True, None):
                    await notes.put("inner")
        async with context.around("acme", False, None):
            assert len(await notes.of("outer")) == 1 and await notes.of("inner") == []
