"""`Sorted()`: a text in the order that people expect, the same on every database.

The declarations and SQLite run when VECTOR2_TEST_ONLY_DB says the modules are
built; PostgreSQL also needs VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG. MySQL,
MariaDB, MongoDB and Neo4j run with their lines in VECTOR2_TEST_SERVERS, as in
test_security_injection.py. Each test needs an empty database: the command in
VECTOR2_TEST_EMPTY_SERVER is run first, with the port of the server behind it."""

import json
import os
import re
import subprocess
import sys
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated

import pytest

from conftest import TCP, file_app, own_database
from vector2 import App, Caller, _loop, command, unit
from vector2.errors import StartupError
from vector2.fields import MaxLen

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Children, Encrypted, Model, Page, Ref, Sorted, add, change, db, key, load, page  # noqa: E402
from vector2.db import encode, schema  # noqa: E402
from vector2.db.schema import spec_of  # noqa: E402


class Shelf(Model, table="so_shelf"):
    id: int = key()


def declared(**fields):
    """A model with `id` and these fields, made now so each test has its own."""
    notes = {"id": int, **{name: hint for name, hint in fields.items()}}
    return type("Task", (Model,), {"__annotations__": notes, "id": key()})


@pytest.mark.parametrize("hint", [int, uuid.UUID, Annotated[int, Ref(Shelf)], Annotated[bytes, MaxLen(8)]])
def test_only_a_plain_text_is_sorted(hint) -> None:
    with pytest.raises(StartupError, match=r"Sorted\(\) suits a plain str"):
        spec_of(declared(title=Annotated[hint, Sorted()]))


def test_the_key_and_the_tenant_are_not_sorted() -> None:
    class Named(Model):
        id: Annotated[str, Sorted()] = key()

    class Owned(Model, tenant=True):
        id: int = key()
        tenant_id: Annotated[str, Sorted()]

    with pytest.raises(StartupError, match=r"Named.id: Sorted\(\) suits a plain str"):
        spec_of(Named)
    with pytest.raises(StartupError, match=r"Owned.tenant_id: the tenant cannot be Sorted\(\)"):
        spec_of(Owned)


def test_an_encrypted_text_is_not_sorted() -> None:
    with pytest.raises(StartupError) as refused:
        spec_of(declared(secret=Annotated[str, Encrypted(), Sorted()]))
    assert str(refused.value) == (
        "Task.secret is Encrypted() and Sorted(): the order would give the text away. Remove one of them."
    )


def test_the_name_of_the_hidden_column_must_be_free() -> None:
    with pytest.raises(StartupError, match=r"title_sorted1: this name is the sort column of title"):
        spec_of(declared(title=Annotated[str, Sorted()], title_sorted1=str))
    # Without `Sorted()` the name means nothing.
    spec = spec_of(declared(title=str, title_sorted1=str))
    assert [found.sorted for found in spec.fields] == [False, False, False]


def test_the_hidden_column_stands_after_the_fields_of_the_class() -> None:
    class Task(Model, tenant=True, table="so_task"):
        id: int = key()
        tenant_id: str
        title: Annotated[str, Sorted()]
        note: Annotated[str | None, Sorted()] = None

    ids = encode.Ids()
    ids.of(Task)
    entry = ids.catalog()[0][0]
    assert entry[2][4:] == (
        ("title_sorted1", "text", True, "sorted", None, None, False, False, None, 0),
        ("note_sorted1", "text", True, "sorted", None, None, False, False, None, 0),
    )
    # Beside the index of the tenant's own, one for each, the tenant first.
    assert entry[8] == ((1, 4), (1, 5))


def test_python_and_rust_name_the_hidden_column_the_same() -> None:
    rust = Path(__file__).parents[2] / "modules/db/core/src/model.rs"
    found = re.search(r'pub const SORTED: &str = "([^"]*)";', rust.read_text(encoding="utf-8"))
    assert found and found[1] == schema.SORTED


# The order of the root collation: signs, digits, then letters without regard to
# accent or case before both count. None is the largest.
ORDER = ["", "_x", "10", "9", "\u00c5ngstr\u00f6m", "ann", "ann ", "\u00c4pfel", "apple", "Apple", "banana",
         "emil", "\u00c9mile", "O'Neil", "strasse", "stra\u00dfe", "Zebra", "zoo", "z" * 10_000, "\u65e5\u672c", None]
# Titles that stand twice: the key of the row decides between them.
TWICE = ["apple", "Zebra", None]
TABLE = "so_task"


class Plain(Model, tenant=True, table=TABLE):
    """The app before `Sorted()`."""

    id: uuid.UUID = key()
    tenant_id: str
    title: str | None = None


class Task(Model, tenant=True, table=TABLE):
    id: uuid.UUID = key()
    tenant_id: str
    title: Annotated[str | None, Sorted()] = None


@dataclass
class New:
    title: Annotated[str, MaxLen(20_000)] | None = None


@dataclass
class Ask:
    cursor: str | None = None


@unit(path="/t")
class Before:
    @db
    def put(self, title: str | None) -> uuid.UUID:
        return add(Plain(title=title)).id

    @command(path="/add", allow="open")
    async def make(self, new: New) -> uuid.UUID:
        return await self.put(new.title)


@unit(path="/t")
class Tasks:
    @db
    def put(self, title: str | None) -> uuid.UUID:
        return add(Task(title=title)).id

    @db
    def rename(self, id: uuid.UUID, title: str | None) -> None:
        change(Task, where=[Task.id == id], title=title)

    @db
    def up(self, cursor: str | None) -> Page[Task]:
        return page(Task, order=Task.title, size=2, cursor=cursor)

    @db
    def down(self, cursor: str | None) -> Page[Task]:
        return page(Task, order=Task.title.desc(), size=2, cursor=cursor)

    @command(path="/add", allow="open")
    async def make(self, new: New) -> uuid.UUID:
        return await self.put(new.title)

    @command(path="/rename/{id}", allow="open")
    async def change_title(self, id: uuid.UUID, new: New) -> None:
        await self.rename(id, new.title)

    @command(path="/up", allow="open")
    async def pages_up(self, ask: Ask) -> Page[Task]:
        return await self.up(ask.cursor)

    @command(path="/down", allow="open")
    async def pages_down(self, ask: Ask) -> Page[Task]:
        return await self.down(ask.cursor)


ADDRESS, LINES = own_database("v2_sorted_text_test")
SERVERS = [lines for lines in os.environ.get("VECTOR2_TEST_SERVERS", "").split("\n\n") if lines.strip()]
BACKENDS = ["sqlite", *(["postgres"] if ADDRESS else []), *SERVERS]
TOKENS = {name: Caller(tenant, name, ("open",)) for name, tenant in (("ann", "t"), ("bob", "u"))}

# In a process of its own: two copies of SQLite in one process break the locks of each other.
_RUN = """
import json, sqlite3, sys
db = sqlite3.connect(sys.argv[1], timeout=30)
with db:
    print(json.dumps(db.execute(sys.argv[2]).fetchall()))
"""


class Command:
    def __init__(self, *words):
        self.left, self.code, self.text = [("db.command/1", "", list(words))], None, ""

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        self.code, self.text = code, text


class Site:
    """One database of the test, and the app before and after `Sorted()`."""

    def __init__(self, backend, folder):
        self.folder = folder
        if backend == "sqlite":
            self.kind, lines = "sqlite", f'kind = "sqlite"\nname = "{folder.as_posix()}/sorted_test.db"'
        elif backend == "postgres":
            self.kind, lines = "postgres", LINES
            self.sql(f"drop table if exists {TABLE}, vector2_migrations, vector2_open_indexes")
        else:
            self.kind = re.search(r'kind = "(\w+)"', backend)[1]
            lines = backend
            port = re.search(r"(?m)^port = (\d+)", backend)[1]
            subprocess.run([*os.environ["VECTOR2_TEST_EMPTY_SERVER"].split(), port], check=True, capture_output=True)
            if self.kind == "neo4j":
                secrets = [sys.executable, "-m", "vector2", "secrets"]
                password = os.environ["VECTOR2_TEST_NEO4J_PASSWORD"]
                for words, given in ((["init"], None), (["set", "db.password"], password)):
                    subprocess.run([*secrets, *words, "--flavor", "dev"], check=True, text=True, input=given,
                                   capture_output=True, cwd=folder)
        driver = "mysql" if self.kind == "mariadb" else self.kind
        self.config = f'{TCP}[modules]\nuse = ["db", "{driver}"]\n[db]\n{lines}\n'

    def sql(self, text):
        """SQLite and PostgreSQL only: what stands in the database."""
        if self.kind == "sqlite":
            file = f"{self.folder.as_posix()}/sorted_test.db"
            done = subprocess.run([sys.executable, "-c", _RUN, file, text], capture_output=True, text=True, check=True)
            return [[None if cell is None else str(cell) for cell in row] for row in json.loads(done.stdout)]
        done = subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-AtF", "\t", "-P", "null=\\N", "-c", text],
                              capture_output=True, text=True, check=True)
        return [[None if cell == "\\N" else cell for cell in line.split("\t")] for line in done.stdout.splitlines()]

    def app(self, unit):
        return file_app(self.folder, self.config, unit, tokens=TOKENS)

    async def command(self, unit, *words):
        job = Command(*words)
        await _loop._command(self.app(unit), job, str(self.folder), "dev")
        return job

    async def migrate(self, unit):
        """`vector2 migrate`, with a yes where the plan asks for one. Gives the plan it asked about."""
        job = await self.command(unit, "migrate")
        if job.code == 0:
            return ""
        token = re.search(r"--approve (\w+)", job.text)
        assert job.code == 3 and token, job.text
        done = await self.command(unit, "migrate", "--approve", token[1])
        assert done.code == 0, done.text
        return job.text


@pytest.fixture(params=BACKENDS, ids=lambda one: one if "\n" not in one else re.search(r'kind = "(\w+)"', one)[1])
def site(request, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    return Site(request.param, tmp_path)


class Served:
    def __init__(self, client):
        self.client = client

    async def post(self, path, body=None, who="ann"):
        reply = await self.client.call("POST", f"/t/{path}", body, self.client.bearer(who))
        assert reply.status in (200, 204), (path, reply.text)
        return reply.json if reply.body else None

    async def add(self, titles, who="ann"):
        return {await self.post("add", {"title": title}, who): title for title in titles}

    async def walk(self, path, between=None):
        """All rows of the pages of 2, as (id, title); `between` runs after the first page."""
        rows, cursor = [], None
        for _ in range(400):
            reply = await self.post(path, {"cursor": cursor})
            rows += [(item["id"], item["title"]) for item in reply["items"]]
            cursor = reply["next"]
            if cursor is None:
                return rows
            if between:
                await between()
                between = None
        raise AssertionError("the pages do not end")


def expected(rows, down=False):
    """`rows` (id -> title) as the pages give them: equal titles by the row key, upwards."""
    place = {title: at for at, title in enumerate(ORDER)}
    by_key = sorted(rows.items())
    return sorted(by_key, key=lambda row: place[row[1]], reverse=down)


async def check_pages(served, rows):
    assert await served.walk("up") == expected(rows)
    assert await served.walk("down") == expected(rows, down=True)


async def test_the_pages_go_in_the_order_of_people(site, serving):
    assert await site.migrate(Tasks) == "", "a new table needs no yes"
    async with serving(site.app(Tasks)) as (client, _):
        served = Served(client)
        rows = await served.add([*reversed(ORDER), *TWICE])
        await served.add(["aaa", "zzz"], who="bob")
        await check_pages(served, rows)
        # A change of a title that was not read yet, between two pages: to the
        # front of the list it is not seen again, and nothing else is lost.
        moved = next(id for id, title in rows.items() if title == "banana")

        async def to_the_front():
            await served.post(f"rename/{moved}", {"title": ""})

        seen = await served.walk("up", between=to_the_front)
        assert seen == [row for row in expected(rows) if row[0] != moved]
        rows[moved] = ""
        await check_pages(served, rows)
        await served.post(f"rename/{moved}", {"title": None})
        rows[moved] = None
        await check_pages(served, rows)


class Crate(Model, tenant=True, table="so_crate"):
    id: uuid.UUID = key()
    tenant_id: str


class Book(Model, tenant=True, table="so_book"):
    id: uuid.UUID = key()
    tenant_id: str
    crate_id: Annotated[uuid.UUID, Ref(Crate)]
    title: Annotated[str, Sorted()]


@dataclass
class CrateView:
    id: uuid.UUID
    titles: Annotated[list[str], Children(Book.crate_id, only=Book.title, by=Book.title.desc())]


@unit(path="/t")
class Crates:
    @db
    def put(self, titles: list[str]) -> uuid.UUID:
        crate = add(Crate())
        add([Book(crate_id=crate.id, title=title) for title in titles])
        return crate.id

    @db
    def read(self, id: uuid.UUID) -> CrateView:
        return load(CrateView, id)

    @command(path="/fill", allow="open")
    async def fill(self) -> list[str]:
        return (await self.read(await self.put(["Zebra", "apple", "\u00c4pfel", "banana"]))).titles


async def test_children_of_a_row_go_in_the_order_of_people(site, serving):
    if site.kind in ("sqlite", "postgres"):
        site.sql("drop table if exists so_book")
        site.sql("drop table if exists so_crate")
    await site.migrate(Crates)
    async with serving(site.app(Crates)) as (client, _):
        assert await Served(client).post("fill") == ["Zebra", "banana", "apple", "\u00c4pfel"]


async def test_migrate_fills_the_old_rows_and_only_what_differs(site, serving):
    assert await site.migrate(Before) == ""
    async with serving(site.app(Before)) as (client, _):
        served = Served(client)
        rows = await served.add([*ORDER, *TWICE])
        # More rows than one block of the fill.
        many = await served.add(["apple"] * 450)
    asked = await site.migrate(Tasks)
    assert ("[review] so_task.title: sorted as people do. Adds a hidden column and its index, "
            "and fills it for the old rows.") in asked, asked
    rows.update(many)
    again = await site.command(Tasks, "migrate")
    assert again.code == 0 and "No pending changes" in again.text, again.text
    if site.kind in ("sqlite", "postgres"):
        keys = f"select title, title_sorted1 from {TABLE} order by id"
        filled = site.sql(keys)
        assert all((title is None) == (hidden is None) for title, hidden in filled), filled[:5]
        assert all(len(hidden) <= 240 for _, hidden in filled if hidden is not None)
        # Running it again writes no row.
        versions = f"select xmin, id from {TABLE} order by id" if site.kind == "postgres" else None
        before = versions and site.sql(versions)
        assert (await site.command(Tasks, "migrate")).code == 0
        assert (versions and site.sql(versions)) == before and site.sql(keys) == filled
        # Another program writes the title only: the next `migrate` makes the keys again.
        changed, emptied = [id for id, title in rows.items() if title in ("ann", "zoo")]
        quoted = (lambda id: f"'{id}'")
        site.sql(f"update {TABLE} set title = 'strasse' where id = {quoted(changed)}")
        site.sql(f"update {TABLE} set title = null where id = {quoted(emptied)}")
        rows[changed], rows[emptied] = "strasse", None
        assert (await site.command(Tasks, "migrate")).code == 0
    async with serving(site.app(Tasks)) as (client, _):
        served = Served(client)
        assert (await served.walk("up")) == expected(rows)


HIDDEN_ROWS = "so_task: row security hides the rows of the tenants, so the order of old rows is not filled"


async def test_with_row_security_migrate_says_that_old_rows_are_not_filled(site):
    """It does not fail: a new table, or one that only the app wrote, needs no fill."""
    if site.kind != "postgres":
        pytest.skip("row security is PostgreSQL's")
    site.config += "row_security = true\n"
    await site.migrate(Before)
    assert HIDDEN_ROWS not in (await site.command(Before, "migrate")).text
    asked = await site.command(Tasks, "migrate")
    assert asked.code == 3 and HIDDEN_ROWS not in asked.text, asked.text
    done = await site.command(Tasks, "migrate", "--approve", re.search(r"--approve (\w+)", asked.text)[1])
    assert done.code == 0 and "Applied" in done.text and HIDDEN_ROWS in done.text, done.text


async def test_a_fill_that_fails_keeps_the_text_of_the_steps(site):
    if site.kind != "postgres":
        pytest.skip("one database is enough, and this one stops a write easily")
    await site.migrate(Tasks)
    site.sql(f"insert into {TABLE} (id, tenant_id, title) values ('{uuid.uuid4()}', 'one', 'pear')")
    site.sql("create or replace function so_stop() returns trigger language plpgsql as "
             "$$ begin raise exception 'secret detail'; end $$")
    site.sql(f"create trigger so_stop before update on {TABLE} for each row execute function so_stop()")
    job = await site.command(Tasks, "migrate")
    assert job.code == 1, job.text
    assert "No pending changes" in job.text and "the order of Sorted() texts is not filled" in job.text, job.text
    assert "Run vector2 migrate again" in job.text and "secret detail" not in job.text, job.text


async def test_a_database_in_memory_has_nothing_to_fill(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    config = f'{TCP}[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = ":memory:"\n'
    job = Command("migrate")
    await _loop._command(file_app(tmp_path, config, Tasks, tokens=TOKENS), job, str(tmp_path), "dev")
    assert job.code == 0, job.text


class Seen(Model, tenant=True, table="so_seen", audit=True):
    id: uuid.UUID = key()
    tenant_id: str
    title: Annotated[str | None, Sorted()] = None


class Unseen(Model, tenant=True, table="so_seen", audit=True):
    id: uuid.UUID = key()
    tenant_id: str
    title: str | None = None


@unit(path="/t")
class AuditedBefore:
    @db
    def put(self, title: str | None) -> uuid.UUID:
        return add(Unseen(title=title)).id

    @command(path="/add", allow="open")
    async def make(self, new: New) -> uuid.UUID:
        return await self.put(new.title)


@unit(path="/t")
class Audited:
    @db
    def put(self, title: str | None) -> uuid.UUID:
        return add(Seen(title=title)).id

    @command(path="/add", allow="open")
    async def make(self, new: New) -> uuid.UUID:
        return await self.put(new.title)


async def test_the_audit_log_has_no_sort_key_and_a_fill_writes_no_entry(site, serving):
    if site.kind != "postgres":
        pytest.skip("the audit log is PostgreSQL's")
    site.sql("drop table if exists so_seen, v2_audit cascade")
    await site.migrate(AuditedBefore)
    async with serving(site.app(AuditedBefore)) as (client, _):
        await Served(client).add(["Zebra"])
    entries = "select count(*) from v2_audit"
    assert site.sql(entries) == [["1"]]
    await site.migrate(Audited)
    assert site.sql("select title_sorted1 is not null from so_seen") == [["t"]]
    assert site.sql(entries) == [["1"]], "a fill is no change of the row"
    async with serving(site.app(Audited)) as (client, _):
        await Served(client).add(["apple"])
    assert site.sql(entries) == [["2"]]
    assert site.sql("select count(*) from v2_audit where changes like '%sorted1%'") == [["0"]]
