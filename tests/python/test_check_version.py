"""`vector2 check` warns of a version that is compared without `lock=True` and then
written, and stays silent when it cannot tell surely.

Needs the module `db`."""

import pytest

pytest.importorskip("vector2.db")

from vector2.db import Model, change, check, db, get, key, save, version  # noqa: E402
from vector2.db import version_check  # noqa: E402
from vector2.errors import Conflict  # noqa: E402


class Task(Model, table="check_version_task"):
    id: int = key()
    title: str
    at: int = version()


class Unlocked:
    @db
    def rename(self, id: int, at: int, title: str) -> None:
        row = get(Task, id)
        check(row.at == at, Conflict("changed"))
        change(Task, id, title=title)


class Sure:
    @db
    def locked(self, id: int, at: int) -> None:
        row = get(Task, id, lock=True)
        check(row.at == at, Conflict("changed"))
        change(Task, id, title="x")

    @db
    def guarded(self, id: int, at: int) -> None:
        row = get(Task, id)
        check(row.at == at, Conflict("changed"))
        save(row, version=at)

    @db
    def only_reads(self, id: int, at: int) -> None:
        row = get(Task, id)
        check(row.at == at, Conflict("changed"))


def test_the_plain_form_is_told_with_its_file_and_line():
    found = version_check.check([Unlocked])
    assert len(found) == 1
    file, line, text = found[0]
    assert file == __file__ and "check(row.at == at" in open(file, encoding="utf-8").read().splitlines()[line - 1]
    assert "Unlocked.rename compares row.at without a lock" in text


def test_a_lock_a_version_on_save_and_a_read_are_silent():
    assert version_check.check([Sure]) == []
    assert version_check.check([Unlocked], locked=[Unlocked]) == []
