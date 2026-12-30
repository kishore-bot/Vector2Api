"""A caller of one tenant cannot write to a row of another tenant, nor link to one.

Every attack is sent over HTTP by tenant "two" at rows of tenant "one", both on a
route that the engine answers without Python and on its twin that runs Python. The
rows are then read from the database itself. `change` and `remove` name the rows
that match, so a row of another tenant is not refused: nothing matches, the answer
is the one for an id that does not exist, and nothing is written.

SQLite runs when VECTOR2_TEST_ONLY_DB says the modules are built; PostgreSQL also
needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG. Row security is off, so that
only the engine keeps the tenants apart."""

import json
import os
import subprocess
import sys
import uuid
from typing import Annotated

import pytest

from conftest import TCP, own_database
from vector2 import App, Caller, _loop, command, repo, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Deleted, Model, Ref, add, call, change, db, key, remove, save, version  # noqa: E402

ADDRESS, LINES = own_database("v2_other_tenant_test")
BACKENDS = [
    "sqlite",
    pytest.param("postgres", marks=pytest.mark.skipif(not ADDRESS, reason="VECTOR2_TEST_DB is not set")),
]
TOKENS = {"one": Caller("one", "ann", ("rows:write",)), "two": Caller("two", "bob", ("rows:write",))}
TABLES = ("ot_board", "ot_card", "ot_slip")


class Board(Model, tenant=True, table="ot_board"):
    id: uuid.UUID = key()
    tenant_id: str
    name: str


class Card(Model, tenant=True, table="ot_card"):
    id: uuid.UUID = key()
    tenant_id: str
    title: str
    board_id: Annotated[uuid.UUID | None, Ref(Board)] = None
    rev: int = version()


class Slip(Model, tenant=True, table="ot_slip"):
    """A row that `remove` only marks."""

    id: uuid.UUID = key()
    tenant_id: str
    title: str
    gone: Deleted = None


@repo
class Rows:
    @db
    def board(self, name: str) -> uuid.UUID:
        return add(Board(name=name)).id

    @db
    def card(self, title: str, board: uuid.UUID) -> uuid.UUID:
        return add(Card(title=title, board_id=board)).id

    @db
    def slip(self, title: str) -> uuid.UUID:
        return add(Slip(title=title)).id

    @db
    def put(self, id: uuid.UUID, title: str) -> uuid.UUID:
        return add(Card(id=id, title=title)).id

    @db
    def change(self, id: uuid.UUID, title: str) -> None:
        change(Card, where=[Card.id == id], title=title)

    @db
    def move(self, id: uuid.UUID, board: uuid.UUID) -> None:
        change(Card, where=[Card.id == id], board_id=board)

    @db
    def save(self, id: uuid.UUID, title: str) -> None:
        save(Card, id, title=title)

    @db
    def keep(self, id: uuid.UUID, title: str, rev: int) -> None:
        save(Card, id, version=rev, title=title)

    @db
    def remove(self, id: uuid.UUID) -> None:
        remove(Card, where=[Card.id == id])

    @db
    def drop(self, id: uuid.UUID) -> None:
        remove(Slip, where=[Slip.id == id])


@unit(path="/straight")
class Straight:
    """Only hands on: the engine answers without Python."""

    rows: Rows

    @command(path="/board/{name}", allow="rows:write")
    async def board(self, name: str) -> uuid.UUID:
        return await self.rows.board(name)

    @command(path="/card/{title}/{board}", allow="rows:write")
    async def card(self, title: str, board: uuid.UUID) -> uuid.UUID:
        return await self.rows.card(title, board)

    @command(path="/slip/{title}", allow="rows:write")
    async def slip(self, title: str) -> uuid.UUID:
        return await self.rows.slip(title)

    @command(path="/put/{id}/{title}", allow="rows:write")
    async def put(self, id: uuid.UUID, title: str) -> uuid.UUID:
        return await self.rows.put(id, title)

    @command(path="/change/{id}/{title}", allow="rows:write")
    async def change(self, id: uuid.UUID, title: str) -> None:
        return await self.rows.change(id, title)

    @command(path="/move/{id}/{board}", allow="rows:write")
    async def move(self, id: uuid.UUID, board: uuid.UUID) -> None:
        return await self.rows.move(id, board)

    @command(path="/save/{id}/{title}", allow="rows:write")
    async def save(self, id: uuid.UUID, title: str) -> None:
        return await self.rows.save(id, title)

    @command(path="/keep/{id}/{title}/{rev}", allow="rows:write")
    async def keep(self, id: uuid.UUID, title: str, rev: int) -> None:
        return await self.rows.keep(id, title, rev)

    @command(path="/remove/{id}", allow="rows:write")
    async def remove(self, id: uuid.UUID) -> None:
        return await self.rows.remove(id)

    @command(path="/drop/{id}", allow="rows:write")
    async def drop(self, id: uuid.UUID) -> None:
        return await self.rows.drop(id)


@unit(path="/python")
class Python:
    """The same routes, each with a line of its own after the call."""

    rows: Rows

    @command(path="/board/{name}", allow="rows:write")
    async def board(self, name: str) -> uuid.UUID:
        made = await self.rows.board(name)
        return made

    @command(path="/card/{title}/{board}", allow="rows:write")
    async def card(self, title: str, board: uuid.UUID) -> uuid.UUID:
        made = await self.rows.card(title, board)
        return made

    @command(path="/slip/{title}", allow="rows:write")
    async def slip(self, title: str) -> uuid.UUID:
        made = await self.rows.slip(title)
        return made

    @command(path="/put/{id}/{title}", allow="rows:write")
    async def put(self, id: uuid.UUID, title: str) -> uuid.UUID:
        made = await self.rows.put(id, title)
        return made

    @command(path="/change/{id}/{title}", allow="rows:write")
    async def change(self, id: uuid.UUID, title: str) -> None:
        made = await self.rows.change(id, title)
        return made

    @command(path="/move/{id}/{board}", allow="rows:write")
    async def move(self, id: uuid.UUID, board: uuid.UUID) -> None:
        made = await self.rows.move(id, board)
        return made

    @command(path="/save/{id}/{title}", allow="rows:write")
    async def save(self, id: uuid.UUID, title: str) -> None:
        made = await self.rows.save(id, title)
        return made

    @command(path="/keep/{id}/{title}/{rev}", allow="rows:write")
    async def keep(self, id: uuid.UUID, title: str, rev: int) -> None:
        made = await self.rows.keep(id, title, rev)
        return made

    @command(path="/remove/{id}", allow="rows:write")
    async def remove(self, id: uuid.UUID) -> None:
        made = await self.rows.remove(id)
        return made

    @command(path="/drop/{id}", allow="rows:write")
    async def drop(self, id: uuid.UUID) -> None:
        made = await self.rows.drop(id)
        return made


class _Migrate:
    """The job of `vector2 migrate`, as the engine gives it to `_command`. `create`
    would not do: the name of this run's PostgreSQL database does not end in `_test`."""

    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


class Two:
    """The served app, the rows of both tenants and the database behind them."""

    def __init__(self, client, way, ran, read) -> None:
        self.client, self.way, self.ran, self.read = client, way, ran, read

    async def send(self, who: str, path: str):
        self.ran.clear()
        reply = await self.client.call("POST", f"/{self.way}/{path}", headers=self.client.bearer(who))
        # The route went the way that its name says.
        assert len(self.ran) == (self.way == "python"), (path, self.ran, reply.text)
        return reply

    async def made(self, who: str, path: str) -> str:
        reply = await self.send(who, path)
        assert reply.status == 200, reply.text
        return reply.json

    async def done(self, who: str, path: str) -> None:
        reply = await self.send(who, path)
        assert (reply.status, reply.body) == (200, b"null"), reply.text

    async def refused(self, path: str, status: int, code: str, message: str | None) -> None:
        before = self.read()
        reply = await self.send("two", path)
        assert reply.status == status, reply.text
        assert reply.json["error"]["code"] == code, reply.text
        assert message is None or reply.json["error"]["message"] == message, reply.text
        assert self.read() == before

    async def matches_nothing(self, path: str) -> None:
        before = self.read()
        await self.done("two", path)
        assert self.read() == before

    def row(self, table: str, tenant: str, title: str):
        """The one row with this title, or None."""
        found = [row for row in self.read()[table] if (row["tenant_id"], row["title"]) == (tenant, title)]
        assert len(found) <= 1, found
        return found[0] if found else None

    def board_of(self, tenant: str):
        (found,) = [row["id"] for row in self.read()["ot_board"] if row["tenant_id"] == tenant]
        return found


# Run by a process of its own: `sqlite3` inside the process of the server read old
# rows (why is not checked; the server has a SQLite library of its own).
_READ = """
import json, sqlite3, sys
connection = sqlite3.connect(sys.argv[1])
connection.row_factory = sqlite3.Row
print(json.dumps({table: [dict(row) for row in connection.execute(f"select * from {table} order by id")]
                  for table in sys.argv[2:]}))
"""


def sqlite_rows(path):
    def read():
        command = [sys.executable, "-I", "-c", _READ, path, *TABLES]
        done = subprocess.run(command, check=True, capture_output=True, text=True)
        return json.loads(done.stdout)

    return read


def postgres_rows():
    def one(table):
        text = f"select coalesce(json_agg(t order by t.id), '[]') from {table} t"
        done = subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text],
                              check=True, capture_output=True, text=True)
        return json.loads(done.stdout)

    return {table: one(table) for table in TABLES}


@pytest.fixture(params=["straight", "python"])
def way(request):
    return request.param


@pytest.fixture(params=BACKENDS)
def config(request, tmp_path, monkeypatch):
    """The `vector.toml` text of an empty database, and how to read its tables."""
    monkeypatch.chdir(tmp_path)
    if request.param == "sqlite":
        path = f"{tmp_path.as_posix()}/other_tenant_test.db"
        module, lines, read = "sqlite", f'kind = "sqlite"\nname = "{path}"', sqlite_rows(path)
    else:
        module, lines, read = "postgres", LINES, postgres_rows
        # Empty, also of the revisions that `migrate` wrote for the test before.
        for text in ("drop schema public cascade", "create schema public"):
            subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)
    return f'{TCP}[modules]\nuse = ["db", "{module}"]\n[db]\n{lines}\n', read


@pytest.fixture
def two(config, way, serving, tmp_path, monkeypatch):
    """`async with two as app:` with a board, a card and a slip for each tenant."""
    text, read = config
    ran = []
    run = call.run

    async def counted(*args, **kwargs):
        ran.append(args)
        return await run(*args, **kwargs)

    monkeypatch.setattr(call, "run", counted)

    def app() -> App:
        return App(Straight, Python, tokens=TOKENS, config=text)

    class Opened:
        async def __aenter__(self) -> Two:
            await _loop._command(app(), _Migrate(), str(tmp_path), "dev")
            self.serving = serving(app())
            client, _ = await self.serving.__aenter__()
            made = Two(client, way, ran, read)
            for who in ("one", "two"):
                board = await made.made(who, f"board/{who}")
                setattr(made, f"{who}_board", board)
                setattr(made, f"{who}_card", await made.made(who, f"card/{who}/{board}"))
                setattr(made, f"{who}_slip", await made.made(who, f"slip/{who}"))
            return made

        async def __aexit__(self, *error):
            return await self.serving.__aexit__(*error)

    return Opened()


async def test_change_by_id(two):
    async with two as app:
        for id in (app.one_card, str(uuid.uuid4())):
            await app.matches_nothing(f"change/{id}/taken")
        await app.done("one", f"change/{app.one_card}/mine")
        assert app.row("ot_card", "one", "mine")["rev"] == 2


@pytest.mark.parametrize("path", ["save/{id}/{title}", "keep/{id}/{title}/1"], ids=["plain", "with-version"])
async def test_save_with_the_id_of_the_row(two, path):
    async with two as app:
        await app.refused(path.format(id=app.one_card, title="taken"), 404, "E_NOT_FOUND", "Card not found")
        await app.done("one", path.format(id=app.one_card, title="mine"))
        assert app.row("ot_card", "one", "mine")["rev"] == 2


async def test_remove(two):
    async with two as app:
        for id in (app.one_card, str(uuid.uuid4())):
            await app.matches_nothing(f"remove/{id}")
        await app.done("one", f"remove/{app.one_card}")
        assert app.row("ot_card", "one", "one") is None
        assert app.row("ot_card", "two", "two") is not None


async def test_soft_remove(two):
    async with two as app:
        assert app.row("ot_slip", "one", "one")["gone"] is None
        for id in (app.one_slip, str(uuid.uuid4())):
            await app.matches_nothing(f"drop/{id}")
        await app.done("one", f"drop/{app.one_slip}")
        assert app.row("ot_slip", "one", "one")["gone"] is not None
        assert app.row("ot_slip", "two", "two")["gone"] is None


async def test_add_with_a_link_to_the_row(two):
    async with two as app:
        await app.refused(f"card/linked/{app.one_board}", 404, "E_NOT_FOUND", "board_id not found")
        await app.made("one", f"card/linked/{app.one_board}")
        assert app.row("ot_card", "one", "linked")["board_id"] == app.board_of("one")
        await app.made("two", f"card/linked/{app.two_board}")
        assert app.row("ot_card", "two", "linked")["board_id"] == app.board_of("two")


async def test_change_an_own_row_to_link_to_the_row(two):
    async with two as app:
        second = await app.made("one", "board/second")
        await app.refused(f"move/{app.two_card}/{app.one_board}", 404, "E_NOT_FOUND", "board_id not found")
        before = app.row("ot_card", "one", "one")["board_id"]
        await app.done("one", f"move/{app.one_card}/{second}")
        assert app.row("ot_card", "one", "one")["board_id"] != before
        own = await app.made("two", "board/own")
        linked = app.row("ot_card", "two", "two")["board_id"]
        await app.done("two", f"move/{app.two_card}/{own}")
        assert app.row("ot_card", "two", "two")["board_id"] != linked


async def test_add_with_the_id_of_the_row(two):
    async with two as app:
        # No message: docs/errors.md promises "id is taken", PostgreSQL gives only the general text.
        await app.refused(f"put/{app.one_card}/taken", 409, "E_CONFLICT", None)
        # Once the id is free, the very same call passes; so does a new id for "two".
        await app.done("one", f"remove/{app.one_card}")
        assert await app.made("one", f"put/{app.one_card}/again") == app.one_card
        fresh = str(uuid.uuid4())
        assert await app.made("two", f"put/{fresh}/fresh") == fresh
        assert app.row("ot_card", "two", "fresh") is not None
