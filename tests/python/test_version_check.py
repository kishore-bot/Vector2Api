"""`vector2 check` warns for a version compared without a lock before a write."""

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
