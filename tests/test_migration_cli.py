"""Run real migration commands and reload an app against a fresh PostgreSQL database."""

import json
import subprocess

from test_dev import APP, VECTOR, dev

from vector2.config.settings import Config
from vector2.data.db import open_db

SOURCE = APP.replace("app = App(Shop, provide=[store])", """
import json
import os
from vector2 import Model, key

class Item(Model):
    id: int = key()
    label: str | None = None

app = App(Shop, provide=[store], config={"database": json.loads(os.environ["TEST_VECTOR_DATABASE"])})
""")


def test_db_commands(tmp_path, database, monkeypatch):
    monkeypatch.setenv("TEST_VECTOR_DATABASE", json.dumps(database))
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    app = tmp_path / "example.py"
    app.write_text(SOURCE)

    def run(*args, ok=True, flavor="dev"):
        result = subprocess.run(
            [VECTOR, "db", *args, "--app", str(app), "--flavor", flavor],
            cwd=tmp_path, text=True, capture_output=True, timeout=20,
        )
        assert result.returncode == (0 if ok else 1), result.stdout + result.stderr
        assert "Traceback" not in result.stderr
        return result.stdout + result.stderr

    assert "table.old=new" in run("generate", "--rename", "label", ok=False)
    assert "only one" in run("generate", "--rename", "a=b", "--rename", "a=c", ok=False)
    assert "release uses the database of dev" in run("apply", flavor="release", ok=False)
    run("init")
    run("migrate")
    run("status")
    run("schema", "diff")
    app.write_text(SOURCE.replace("label:", "description:"))
    run("migration", "create", "rename_label", "--rename", "items.label=description")
    review = run("inspect")
    assert "RENAME" in review.upper() and "description" in review
    run("apply", "--approve", "wrong", ok=False)


async def test_dev_migrates_before_switching(dev, database, monkeypatch):
    monkeypatch.setenv("TEST_VECTOR_DATABASE", json.dumps(database))

    async def body(it):
        await it.until("ready  https")
        async with open_db(Config({"database": database}).database) as db:
            await db.sql(t"INSERT INTO items (label) VALUES ('keep')")
            it.edit("label: str", "extra: int | None = None\n    label: str")
            await it.until("ready  https")
            assert await db._dicts(t"SELECT label, extra FROM items") == [{"label": "keep", "extra": None}]
            it.edit("label: str | None = None", "")
            await it.until("The version before this one is still running")
            assert await db._dicts(t"SELECT label FROM items") == [{"label": "keep"}]
            assert await it.get("/shop/word") == (200, b'"one"')

    await dev(body, SOURCE)
