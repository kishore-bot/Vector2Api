"""`vector2 check` warns for a version compared without a lock before a write."""

import subprocess
import sys

from vector2.db import Model, check, db, get, key, save, version, version_check
from vector2.errors import Conflict


class Note(Model):
    id: int = key()
    text: str
    seen: int = version()


class Notes:
    @db
    def plain(self, id: int, seen: int, text: str) -> None:
        row = get(Note, id)
        check(row.seen == seen, Conflict("changed"))
        save(Note, id, text=text)

    @db
    def locked(self, id: int, seen: int, text: str) -> None:
        row = get(Note, id, lock=True)
        check(row.seen == seen, Conflict("changed"))
        save(Note, id, text=text)

    @db
    def guarded(self, id: int, seen: int, text: str) -> None:
        save(Note, id, version=seen, text=text)

    @db
    def reads(self, id: int, seen: int) -> None:
        row = get(Note, id)
        check(row.seen == seen, Conflict("changed"))


def test_only_the_compare_before_an_unguarded_write_is_told():
    [(file, line, text)] = version_check.check([Notes])
    assert file == __file__ and "Notes.plain compares row.seen" in text
    with open(__file__, encoding="utf-8") as source:
        assert "check(row.seen == seen" in source.read().splitlines()[line - 1]
    # A command with `lock=` reaches the class: it runs one at a time.
    assert version_check.check([Notes], [Notes]) == []


APP = """
from vector2 import App, unit
from vector2.db import Model, check, db, get, key, save, version
from vector2.errors import Conflict


class Note(Model):
    id: int = key()
    text: str
    seen: int = version()


@unit
class Notes:
    @db
    def change_text(self, id: int, seen: int, text: str) -> None:
        row = get(Note, id)
        check(row.seen == seen, Conflict("changed"))
        save(Note, id, text=text)


app = App(Notes)
"""


def test_vector2_check_says_it_with_file_and_line(tmp_path):
    (tmp_path / "vector.toml").write_text(
        '[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "notes.db"\n', encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    ran = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True, timeout=60)
    said = ran.stdout + ran.stderr
    assert ran.returncode == 0, said
    assert "app.py:18" in said and "compares row.seen without a lock" in said, said
