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
