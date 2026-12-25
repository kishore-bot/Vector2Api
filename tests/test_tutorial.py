"""docs/dev/tutorial.md, run as it stands there, in a process and a folder of its own, and the
repair of the upgrade page."""

import os
import re
import sqlite3
import subprocess
import sys
from datetime import datetime
from pathlib import Path

import vector2
from vector2 import Model, Select, key, now
from vector2.api.docs import FIRST_LINE
from vector2.config.settings import Config
from vector2.data.db import open_db

ROOT = Path(__file__).parent.parent
FILE = re.compile(r"^`([\w/.]+)`:\n\n```(?:python|toml)\n(.*?)^```$", re.M | re.S)


def test_the_tutorial_works(tmp_path):
    files = dict(FILE.findall((ROOT / "docs/dev/tutorial.md").read_text(encoding="utf-8")))
    assert len(files) == 10, sorted(files)
    for name, text in files.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        if path.parent not in (tmp_path, tmp_path / "tests"):
            (path.parent / "__init__.py").touch()
    (tmp_path / "docs").mkdir()             # `vector new` wrote this one for its own routes
    (tmp_path / "docs/api.md").write_text(FIRST_LINE, encoding="utf-8")

    env = {**os.environ, "PYTHONPATH": os.pathsep.join([str(Path(vector2.__file__).parent.parent), str(tmp_path)]), "PYTHONUTF8": "1"}
    vector = ["-m", "vector2.cli.main"]
    for command in (["tables.py"], [*vector, "docs", "app.py"], [*vector, "check"],
                    ["-m", "pytest", "-q", "-p", "no:cacheprovider", "tests"]):
        done = subprocess.run([sys.executable, *command], cwd=tmp_path, env=env, capture_output=True, text=True,
                              encoding="utf-8", timeout=120, check=False)
        assert done.returncode == 0, f"{command}: {done.stdout}{done.stderr}"
    assert (tmp_path / "tasks.db").exists() and "1 passed" in done.stdout


class UpgradeNote(Model, table="upgrade_notes"):
    id: int = key()
    created: datetime = now()


async def test_the_repair_of_old_sqlite_times(tmp_path):
    """0.3.0 stored `now()` with milliseconds. Then pages show rows twice and `==` misses them."""
    page = (ROOT / "docs/dev/upgrade-to-0-4.md").read_text(encoding="utf-8")
    repair = re.search(r"```sql\n(.*?)```", page, re.S)[1].replace("UPDATE notes", "UPDATE upgrade_notes")
    file = tmp_path / "old.db"
    async with open_db(Config({"database": {"kind": "sqlite", "name": str(file)}}).database) as db:
        await db.create_tables(UpgradeNote)
        await db.add(UpgradeNote())
        old = sqlite3.connect(file)
        with old:
            for n in range(3):
                old.execute("INSERT INTO upgrade_notes (created) VALUES (?)", (f"2026-12-24T10:00:00.04{n}Z",))
        with old:
            assert old.execute(repair).rowcount == 3
            assert old.execute(repair).rowcount == 0        # a second run changes nothing
        old.close()
        for order in ((UpgradeNote.created.asc(), UpgradeNote.id.asc()), (UpgradeNote.created.desc(), UpgradeNote.id.desc())):
            seen, after = [], None
            while len(seen) < 9:
                part = await db.page(Select(UpgradeNote).order(*order), size=1, after=after)
                seen += [row.id for row in part.items]
                if (after := part.next) is None:
                    break
            assert sorted(seen) == [1, 2, 3, 4]
        for row in await db.all(Select(UpgradeNote)):
            assert await db.count(Select(UpgradeNote).where(UpgradeNote.created == row.created)) == 1
