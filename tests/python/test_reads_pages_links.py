"""A cursor that is a field of a class, `!=` on a sealed field that may be empty, a link to a removed row, and `replica=True`
beside row security.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG."""

import logging
import os
import re
import subprocess
import sys
import uuid
from dataclasses import dataclass
from typing import Annotated

import pytest

from conftest import TCP, file_app, own_database
from vector2 import Caller, _loop, command, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Deleted, Encrypted, Model, Page, Ref, add, db, find, key, page, remove  # noqa: E402

ADDRESS, LINES = own_database("v2_reads_pages_links_test")
BACKENDS = [
    "sqlite",
    pytest.param("postgres", marks=pytest.mark.skipif(not ADDRESS, reason="VECTOR2_TEST_DB is not set")),
]
SECRET = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="
# Row security needs a role that is no superuser: the policies count for it.
ROLE = "v2_reads_pages_app"


class Shelf(Model, table="rp_shelf"):
    id: int = key()
    name: str
    gone: Deleted = None


class Book(Model, table="rp_book"):
    id: uuid.UUID = key()
    title: str
    note: str | None = None
    secret: Annotated[str | None, Encrypted(search=True)] = None
    shelf_id: Annotated[int | None, Ref(Shelf)] = None


class Own(Model, tenant=True, table="rp_own"):
    id: uuid.UUID = key()
    tenant_id: str


@dataclass
class Ask:
    cursor: str | None = None


@unit(path="/books")
class Books:
    @db
    def shelf(self, name: str) -> int:
        return add(Shelf(name=name)).id

    @db
    def drop(self, id: int) -> None:
        remove(Shelf, where=[Shelf.id == id])

    @db
    def book(self, title: str, note: str | None = None, secret: str | None = None) -> uuid.UUID:
        return add(Book(title=title, note=note, secret=secret)).id

    @db
    def linked(self, title: str, shelf: int) -> uuid.UUID:
        return add(Book(title=title, shelf_id=shelf)).id

    @db
    def paged(self, ask: Ask) -> Page[Book]:
        return page(Book, order=Book.id, size=1, cursor=ask.cursor)

    @db
    def not_secret(self, secret: str) -> list[Book]:
        return find(Book, where=[Book.secret != secret], order=Book.id, limit=50)

    @db
    def not_both(self, secret: str) -> list[Book]:
        return find(Book, where=[~(Book.secret == secret)], order=Book.id, limit=50)

    @db(replica=True)
    def mine(self) -> list[Own]:
        return find(Own, limit=5)

    @command(path="/shelf/{name}", allow="open")
    async def make_shelf(self, name: str) -> int:
        return await self.shelf(name)

    @command(path="/drop/{id}", allow="open")
    async def drop_shelf(self, id: int) -> None:
        await self.drop(id)

    @command(path="/book/{title}", allow="open")
    async def make_book(self, title: str, note: str | None = None, secret: str | None = None) -> uuid.UUID:
        return await self.book(title, note, secret)

    @command(path="/linked/{shelf}", allow="open")
    async def make_linked(self, shelf: int) -> uuid.UUID:
        return await self.linked("x", shelf)

    @command(path="/paged", allow="open")
    async def pages(self, ask: Ask) -> Page[Book]:
        return await self.paged(ask)

    @command(path="/not/{secret}", allow="open")
    async def not_it(self, secret: str) -> list[str]:
        return [book.title for book in await self.not_secret(secret)]

    @command(path="/neither/{secret}", allow="open")
    async def neither(self, secret: str) -> list[str]:
        return [book.title for book in await self.not_both(secret)]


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

    async def post(self, path: str, body=None):
        return await self.client.call("POST", f"/books/{path}", body, self.client.bearer("ann"))

    async def ok(self, path: str, body=None):
        reply = await self.post(path, body)
        assert reply.status == 200, (path, reply.text)
        return reply.json


@pytest.fixture(params=BACKENDS)
def served(request, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    keys = tmp_path / ".vector" / "keys"
    keys.mkdir(parents=True)
    (keys / "dev.key").write_text(f"vector-key-1:{SECRET}\n", encoding="utf-8")
    (keys / "dev.key").chmod(0o600)
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", "db.encryption_key"],
                   check=True, cwd=tmp_path, text=True, input=SECRET + "\n")
    if request.param == "sqlite":
        module, lines = "sqlite", f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/reads_test.db"'
    else:
        module, lines = "postgres", LINES + "\nrow_security = true"
        sql("drop schema public cascade")
        sql("create schema public")
        sql(f"drop role if exists {ROLE}")
        sql(f"create role {ROLE} login")

    def configured(lines: str):
        config = f'{TCP}[modules]\nuse = ["db", "{module}"]\n[db]\n{lines}\n'
        return file_app(tmp_path, config, Books, tokens={"ann": Caller("t", "ann", ("open",))})

    class Start:
        async def __aenter__(self):
            app = configured(lines)
            await _loop._command(app, _Migrate(), str(tmp_path), "dev")
            if request.param == "postgres":
                for text in (f"grant usage on schema public to {ROLE}",
                             f"grant select, insert, update, delete on all tables in schema public to {ROLE}",
                             f"grant usage, select on all sequences in schema public to {ROLE}"):
                    sql(text)
                app = configured(re.sub(r'(?m)^user = "[^"]*"', f'user = "{ROLE}"', lines))
            self.serving = serving(app)
            client, _ = await self.serving.__aenter__()
            served = Served(client)
            served.backend = request.param
            return served

        async def __aexit__(self, *error):
            return await self.serving.__aexit__(*error)

    return Start()


def sql(text: str) -> None:
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)


async def walk(app, path):
    titles, cursor = [], None
    for _ in range(10):
        reply = await app.ok(path, {"cursor": cursor})
        titles += [item["title"] for item in reply["items"]]
        cursor = reply["next"]
        if cursor is None:
            return titles
    raise AssertionError("the pages do not end")


async def test_the_cursor_of_a_class_reads_every_page(served):
    async with served as app:
        for title in ("a", "b", "c"):
            await app.ok(f"book/{title}")
        assert await walk(app, "paged") == ["a", "b", "c"]


async def test_not_equal_keeps_the_rows_without_a_sealed_value(served):
    async with served as app:
        await app.ok("book/one?secret=s1")
        await app.ok("book/two?secret=s2")
        await app.ok("book/none")
        assert await app.ok("not/s1") == ["two", "none"]
        assert await app.ok("neither/s1") == ["two", "none"]


async def test_a_new_link_to_a_removed_row_is_refused(served):
    async with served as app:
        shelf = await app.ok("shelf/s")
        await app.ok(f"linked/{shelf}")
        await app.ok(f"drop/{shelf}")
        reply = await app.post(f"linked/{shelf}")
        assert (reply.status, reply.json["error"]["code"]) == (404, "E_NOT_FOUND"), reply.text


async def test_replica_with_row_security_is_said_at_the_start(served, caplog):
    with caplog.at_level(logging.WARNING):
        async with served as app:
            said = [r.getMessage() for r in caplog.records if "replica=True" in r.getMessage()]
    if app.backend == "postgres":
        assert said and "Books.mine" in said[0] and "row_security" in said[0], said
    else:
        assert not said, said
