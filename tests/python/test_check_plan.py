"""`vector2 check` on a `@db` function that the start refuses.

Needs the module `sqlite`."""

import json
import subprocess
import sys

import pytest

pytest.importorskip("vector2.sqlite")

APP = '''from vector2 import App, query, unit
from vector2.db import Model, db, find, key


class Note(Model):
    id: int = key()
    title: str


@unit
class Notes:
    @query(public=True)
    @db
    def begin(self, text: str) -> list[Note]:
        return find(Note, where=[Note.title.startswith(text)], limit=5)


app = App(Notes)
'''
CONFIG = '[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "notes.db"\n'


def test_a_function_that_the_start_refuses_is_an_error_of_check(tmp_path):
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "check", "--json"], cwd=tmp_path, capture_output=True, text=True, timeout=60
    )
    problems = json.loads(done.stdout.splitlines()[-1])["problems"]
    said = [one for one in problems if "startswith" in one["text"]]
    assert done.returncode == 1 and [one["level"] for one in said] == ["error"], done.stdout + done.stderr
    assert said[0]["at"]["file"] == "app.py", said


TWICE = '''from vector2 import App, query, unit
from vector2.db import Model, count, db, find, key


class Note(Model, tenant=True):
    id: int = key()
    title: str


@unit
class Notes:
    @query(public=True)
    @db
    def all(self) -> list[Note]:
        return find(Note, limit=5)

    @query(public=True)
    @db
    def number(self) -> int:
        return count(Note)


app = App(Notes)
'''


def checked(folder, app, config):
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(app, encoding="utf-8")
    return subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=folder, capture_output=True, text=True, timeout=60)


def test_one_mistake_in_a_model_is_said_once(tmp_path):
    done = checked(tmp_path, TWICE, CONFIG)
    assert done.returncode == 1 and (done.stdout + done.stderr).count("needs a tenant column") == 1, done.stdout + done.stderr


def test_a_key_that_the_engine_fills_in_says_what_to_do(tmp_path):
    pytest.importorskip("vector2.db")
    config = CONFIG.replace('"sqlite"]', '"sqlite", "static"]', 1) + '[static]\nfolder = "."\n'
    done = checked(tmp_path, APP.replace(".startswith(", ".starts_with("), config)
    said = done.stdout + done.stderr
    assert done.returncode == 1 and "[static] has the key folder" in said and "another key, such as dir" in said, said
