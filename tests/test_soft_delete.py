"""Soft delete: `Deleted` rows are marked, hidden from reads and writes, and restorable. Real PostgreSQL."""

from datetime import datetime
from typing import Annotated

import pytest

from vector2 import Model, NotFound, Repo, key
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.data.db import open_db
from vector2.data.model import Deleted, SoftDelete, meta_of
from vector2.data.soft import restore, with_deleted


class Note(Model):
    id: int = key()
    body: str
    deleted_at: Deleted = None


class Plain(Model):
    id: int = key()
    body: str


def test_a_model_without_the_field_has_no_soft_name():
    assert meta_of(Note).soft_name == "deleted_at"
    assert meta_of(Plain).soft_name is None


def test_deleted_must_be_a_nullable_datetime():
    class BadType(Model):
        id: int = key()
        when: Annotated[str | None, SoftDelete()] = None

    class NotNullable(Model):
        id: int = key()
        when: Annotated[datetime, SoftDelete()] = None

    with pytest.raises(StartupError, match="Deleted is a datetime"):
        meta_of(BadType).columns
    with pytest.raises(StartupError, match="Deleted is a datetime"):
        meta_of(NotNullable).columns


async def test_delete_marks_the_row_and_reads_skip_it(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note, Plain)
        keep = await db.add(Note(body="keep"))
        gone = await db.add(Note(body="gone"))
        await db.delete(gone)

        with pytest.raises(NotFound):
            await db.get(Note, gone.id)
        assert await db.find(Note, gone.id) is None
        assert [note.body for note in await db.all(Note)] == ["keep"]
        assert await db.count(Note) == 1
        assert (await db.get(Note, keep.id)).deleted_at is None

        with with_deleted():
            found = await db.get(Note, gone.id)
            assert found.body == "gone"
            assert found.deleted_at is not None
            assert await db.count(Note) == 2


async def test_a_deleted_row_cannot_be_changed_or_deleted_again(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note)
        gone = await db.add(Note(body="gone"))
        await db.delete(gone)
        with pytest.raises(NotFound):
            await db.delete(gone)
        with pytest.raises(NotFound):
            await db.update(gone, body="changed")
        with with_deleted():
            assert (await db.get(Note, gone.id)).body == "gone"


async def test_restore_clears_the_mark(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note)
        gone = await db.add(Note(body="back"))
        await db.delete(gone)
        restored = await restore(db, gone)
        assert restored.deleted_at is None
        assert (await db.get(Note, gone.id)).body == "back"


async def test_restore_refuses_a_model_without_the_field(database):
    from vector2.core.errors import Invalid

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Plain)
        row = await db.add(Plain(body="x"))
        with pytest.raises(Invalid):
            await restore(db, row)


async def test_a_model_without_the_field_still_really_deletes(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Plain)
        row = await db.add(Plain(body="x"))
        await db.delete(row)
        with with_deleted():
            assert await db.find(Plain, row.id) is None


async def test_repository_reads_honour_the_mark(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note)
        notes = Repo[Note]()
        notes.db = db
        one = await notes.add(Note(body="one"))
        two = await notes.add(Note(body="two"))
        await notes.remove(one)

        with pytest.raises(NotFound):
            await notes.get(one.id)
        assert await notes.count() == 1
        assert await notes.exists(body="two")
        assert not await notes.exists(body="one")
        assert [note.id for note in await notes.find(body="two").all()] == [two.id]
