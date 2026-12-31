"""A write of many rows that points at rows the caller may not see writes nothing.

The rule of `Folder` compares with a list, `user.permissions`, that an earlier read
of the same `@db` function uses too. PostgreSQL counts the rows that were written:
the count has to be that of the rows, not of that list.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import os
import subprocess
import uuid
from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import TCP, own_database
from vector2 import App, Caller, _loop, command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Ref, add, db, find, get, key, set_many  # noqa: E402
from vector2.roles import Access, Can, rule  # noqa: E402

ADDRESS, LINES = own_database("v2_bulk_owner_test")
BACKENDS = [
    "sqlite",
    pytest.param("postgres", marks=pytest.mark.skipif(not ADDRESS, reason="VECTOR2_TEST_DB is not set")),
]
# `few` holds fewer permissions than the tests write rows, `many` holds more.
TOKENS = {
    "few": Caller("t", "ann", ("folders:named", "open")),
    "many": Caller("t", "bob", ("folders:named", "open", "a", "b", "c", "d")),
}


class Folder(Model, table="bo_folder"):
    id: uuid.UUID = key()
    name: str


class Note(Model, table="bo_note"):
    id: uuid.UUID = key()
    title: str
    folder_id: Annotated[uuid.UUID, Ref(Folder)]


class FolderCan(Can):
    NAMED = "folders:named"


@rule(FolderCan.NAMED)
class NamedFolders:
    def only(self, folder: Folder, user: Caller) -> bool:
        return folder.name.in_(user.permissions)


@dataclass
class Move:
    id: uuid.UUID
    folder_id: uuid.UUID


@dataclass
class Moves:
    moves: list[Move]


@dataclass
class Folders:
    folders: list[uuid.UUID]


@unit(path="/notes")
class Notes:
    @db
    def put(self, first: uuid.UUID, folders: list[uuid.UUID]) -> None:
        get(Folder, first)
        add([Note(title="new", folder_id=folder) for folder in folders])

    @db
    def move(self, first: uuid.UUID, moves: list[Move]) -> None:
        get(Folder, first)
        set_many(Note, moves)

    @command(path="/add/{first}", allow=FolderCan.NAMED)
    async def added(self, first: uuid.UUID, new: Folders) -> None:
        await self.put(first, new.folders)

    @command(path="/move/{first}", allow=FolderCan.NAMED)
    async def moved(self, first: uuid.UUID, new: Moves) -> None:
        await self.move(first, new.moves)


@unit(path="/all")
class Every:
    """Without the rule: makes the rows and reads them."""

    @db
    def folder(self, name: str) -> uuid.UUID:
        return add(Folder(name=name)).id

    @db
    def note(self, folder: uuid.UUID) -> uuid.UUID:
        return add(Note(title="old", folder_id=folder)).id

    @db
    def notes(self) -> list[Note]:
        return find(Note, limit=100)

    @command(path="/folder/{name}", allow="open")
    async def make_folder(self, name: str) -> uuid.UUID:
        return await self.folder(name)

    @command(path="/note/{folder}", allow="open")
    async def make_note(self, folder: uuid.UUID) -> uuid.UUID:
        return await self.note(folder)

    @command(path="/notes", allow="open")
    async def every(self) -> list[Note]:
        return await self.notes()


class _Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


class Served:
    def __init__(self, client) -> None:
        self.client = client

    async def post(self, who: str, path: str, body=None):
        return await self.client.call("POST", path, body, self.client.bearer(who))

    async def made(self, path: str) -> str:
        reply = await self.post("few", path)
        assert reply.status == 200, reply.text
        return reply.json

    async def rows(self) -> dict[str, str]:
        reply = await self.post("few", "/all/notes")
        assert reply.status == 200, reply.text
        return {row["id"]: row["folder_id"] for row in reply.json}


@pytest.fixture(params=BACKENDS)
def served(request, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    if request.param == "sqlite":
        module, lines = "sqlite", f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/bulk_owner_test.db"'
    else:
        module, lines = "postgres", LINES
        for text in ("drop schema public cascade", "create schema public"):
            subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)
    text = f'{TCP}[modules]\nuse = ["db", "{module}", "roles"]\n[db]\n{lines}\n'
    app = App(Notes, Every, provide=[Access(rules=[NamedFolders])], tokens=TOKENS, config=text)

    class Start:
        async def __aenter__(self):
            await _loop._command(app, _Migrate(), str(tmp_path), "dev")
            self.serving = serving(app)
            client, _ = await self.serving.__aenter__()
            return Served(client)

        async def __aexit__(self, *error):
            return await self.serving.__aexit__(*error)

    return Start()


@pytest.mark.parametrize("who", ["few", "many"])
async def test_many_new_rows_with_one_hidden_folder_write_nothing(served, who):
    async with served as app:
        open_ = await app.made("/all/folder/open")
        hidden = await app.made("/all/folder/hidden")
        folders = [open_, open_, open_, hidden]
        reply = await app.post(who, f"/notes/add/{open_}", {"folders": folders})
        assert reply.status == 404, reply.text
        assert await app.rows() == {}


@pytest.mark.parametrize("who", ["few", "many"])
async def test_many_changes_with_one_hidden_folder_write_nothing(served, who):
    async with served as app:
        open_ = await app.made("/all/folder/open")
        hidden = await app.made("/all/folder/hidden")
        notes = [await app.made(f"/all/note/{open_}") for _ in range(4)]
        before = await app.rows()
        moves = [{"id": note, "folder_id": open_} for note in notes]
        moves[-1]["folder_id"] = hidden
        reply = await app.post(who, f"/notes/move/{open_}", {"moves": moves})
        assert reply.status == 404, reply.text
        assert await app.rows() == before


@pytest.mark.parametrize("who", ["few", "many"])
async def test_right_writes_of_fewer_rows_than_permissions_are_done(served, who):
    async with served as app:
        open_ = await app.made("/all/folder/open")
        reply = await app.post(who, f"/notes/add/{open_}", {"folders": [open_]})
        assert reply.status == 200, reply.text
        (note,) = await app.rows()
        reply = await app.post(who, f"/notes/move/{open_}", {"moves": [{"id": note, "folder_id": open_}]})
        assert reply.status == 200, reply.text
