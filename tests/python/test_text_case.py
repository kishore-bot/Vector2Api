"""`contains` and `starts_with` with `case=False`, on SQLite.

Needs the modules db, sqlite and testing, as `test_once.py` does."""

import os
from dataclasses import dataclass

import pytest

from conftest import file_app
from vector2 import command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, add, asc, db, find, group, key, optional  # noqa: E402
from vector2.db.words_read import group_model  # noqa: E402
from vector2.testing import Client  # noqa: E402


class CaseNote(Model):
    id: int = key()
    title: str


@unit
class Titles:
    @db
    def put(self, title: str) -> CaseNote:
        return add(CaseNote(title=title))

    @db
    def holding(self, text: str | None = None) -> list[CaseNote]:
        return find(CaseNote, where=[optional(CaseNote.title.contains(text, case=False))], order=CaseNote.id, limit=50)

    @db
    def starting(self, text: str) -> list[CaseNote]:
        return find(CaseNote, where=[CaseNote.title.starts_with(text, case=False)], order=CaseNote.id, limit=50)

    @db
    def exactly(self, text: str) -> list[CaseNote]:
        return find(CaseNote, where=[CaseNote.title.contains(text)], order=CaseNote.id, limit=50)

    @command(path="/{title}", public=True)
    async def new(self, title: str) -> int:
        return (await self.put(title)).id

    @command(public=True)
    async def search(self, text: str, how: str) -> list[str]:
        read = {"holding": self.holding, "starting": self.starting, "exactly": self.exactly}[how]
        return [note.title for note in await read(text)]


async def test_case_false_finds_without_case_and_takes_signs_as_text(tmp_path):
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "testing"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/case_test.db"\n'
    )
    async with Client(file_app(tmp_path, config, Titles)) as client:
        for title in ("Buy MILK", "milk_run", "milkXrun", "100%"):
            await client.call(Titles.new, title)

        async def found(how: str, text: str) -> list[str]:
            return await client.call(Titles.search, text, how)

        assert await found("holding", "Milk") == ["Buy MILK", "milk_run", "milkXrun"]
        assert await found("starting", "MILK") == ["milk_run", "milkXrun"]
        assert await found("holding", "K_R") == ["milk_run"]
        assert await found("holding", "%") == ["100%"]
        assert await found("exactly", "MILK") == ["Buy MILK"]


class Word(Model):
    id: int = key()
    kind: str


@dataclass
class Kinds:
    """Only the values: no number names the model."""

    kind: str


@unit
class Words:
    @db
    def put(self, kind: str) -> Word:
        return add(Word(kind=kind))

    @db
    def kinds(self) -> list[Kinds]:
        return group(Kinds, of=Word, order=asc("kind"))

    @command(path="/{kind}", public=True)
    async def new(self, kind: str) -> int:
        return (await self.put(kind)).id

    @command(public=True)
    async def each(self) -> list[Kinds]:
        return await self.kinds()


async def test_a_group_without_a_number_gives_each_value_once(tmp_path):
    config = (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "testing"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/group_test.db"\n'
    )
    async with Client(file_app(tmp_path, config, Words)) as client:
        for kind in ("b", "a", "b"):
            await client.call(Words.new, kind)
        assert await client.call(Words.each) == [Kinds("a"), Kinds("b")]


def test_a_group_that_names_no_model_says_what_to_write():
    with pytest.raises(TypeError, match="of=Model"):
        group_model(Kinds, None, None, (), ("nothing",), {"Word": Word})
    assert group_model(Kinds, None, None, (), ("kind",), {"Word": Word, "Model": Model}) is Word
