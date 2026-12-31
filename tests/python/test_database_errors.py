"""What the errors of a database become: a status, a code and a message that names
the field, never the value and no SQL.

SQLite needs VECTOR2_TEST_ONLY_DB (the modules are built); PostgreSQL also needs
VECTOR2_TEST_DB (the address for `psql`) and VECTOR2_TEST_DB_CONFIG."""

import os
import re
import subprocess
from typing import Annotated

import pytest

from conftest import TCP
from vector2 import App, Invalid, VectorError, _loop, command, on_error, service, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Ref, add, change, db, key, remove  # noqa: E402

SHARED = os.environ.get("VECTOR2_TEST_DB_CONFIG")
BACKENDS = ["sqlite", *(["postgres"] if SHARED and os.environ.get("VECTOR2_TEST_DB") else [])]
ADDRESS = os.environ.get("VECTOR2_TEST_DB")
# A database of its own, beside the shared one: the test makes it and drops it.
OWN = "v2_database_errors_test"
SECRET = "do-not-repeat-4711"
MOST = 2**63 - 1


class Shelf(Model, table="errors_shelf", unique=[("code",)]):
    id: int = key()
    code: str
    count: int = 0


class Box(Model, table="errors_box"):
    id: int = key()
    shelf: Annotated[int, Ref(Shelf)]


class Room(Model, table="errors_room"):
    name: str = key()


@unit(path="/shelves")
class Shelves:
    @db
    @command(path="/room/{name}", public=True)
    def room(self, name: str) -> None:
        add(Room(name=name))

    @db
    def make(self, code: str, count: int) -> int:
        return add(Shelf(code=code, count=count)).id

    @db
    def box(self, shelf: int) -> int:
        return add(Box(shelf=shelf)).id

    @db
    def more(self, id: int, by: int) -> None:
        change(Shelf, where=[Shelf.id == id], count=Shelf.count + by)

    # Answered without Python.
    @db
    @command(path="/straight/{id}/{by}", public=True)
    def straight(self, id: int, by: int) -> None:
        change(Shelf, where=[Shelf.id == id], count=Shelf.count + by)

    @db
    def drop(self, id: int) -> None:
        remove(Shelf, where=[Shelf.id == id])

    @command(path="/make/{code}/{count}", public=True)
    async def made(self, code: str, count: int) -> int:
        return await self.make(code, count)

    @command(path="/box/{shelf}", public=True)
    async def boxed(self, shelf: int) -> int:
        return await self.box(shelf)

    @command(path="/more/{id}/{by}", public=True)
    async def added(self, id: int, by: int) -> None:
        await self.more(id, by)

    @command(path="/drop/{id}", public=True)
    async def dropped(self, id: int) -> None:
        await self.drop(id)


@service
class Worded:
    @on_error(Invalid)
    def invalid(self, error: Invalid) -> VectorError:
        return Invalid(f"worded: {error}")


class _Migrate:
    """The job of `vector2 migrate`, as the engine gives it to `_command`."""

    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


def psql(statement):
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", statement], check=True, capture_output=True)


@pytest.fixture(params=BACKENDS)
def backend(request):
    if request.param == "postgres":
        psql(f"DROP DATABASE IF EXISTS {OWN} WITH (FORCE)")
        psql(f"CREATE DATABASE {OWN}")
    yield request.param
    if request.param == "postgres":
        psql(f"DROP DATABASE {OWN} WITH (FORCE)")


async def made_for(backend, tmp_path):
    if backend == "sqlite":
        lines = f'kind = "sqlite"\nname = "{tmp_path.as_posix()}/errors_test.db"'
        modules = '"db", "sqlite"'
    else:
        lines, modules = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', SHARED), '"db", "postgres"'
    made = f"{TCP}[modules]\nuse = [{modules}]\n[db]\n{lines}\n"
    await _loop._command(App(Shelves, config=made), _Migrate(), str(tmp_path), "dev")
    return made


def said(reply):
    return reply.status, reply.json["error"]["code"], reply.json["error"]["message"]


def named(reply):
    return [(one["in"], one["field"], one["rule"]) for one in reply.json["error"].get("fields", [])]


async def test_the_errors_of_a_database(serving, tmp_path, backend):
    config = await made_for(backend, tmp_path)
    async with serving(App(Shelves, config=config, provide=[Worded])) as (client, _):
        code = SECRET
        first = await client.call("POST", f"/shelves/make/{code}/{MOST}")
        assert first.status == 200, first.text
        shelf = first.json
        twice = await client.call("POST", f"/shelves/make/{code}/1")
        assert said(twice) == (409, "E_CONFLICT", "code is taken")
        assert named(twice) == [("path", "code", "unique")], twice.text
        assert (await client.call("POST", f"/shelves/room/{code}")).status == 200
        key_twice = await client.call("POST", f"/shelves/room/{code}")
        assert said(key_twice) == (409, "E_CONFLICT", "name is taken")
        assert named(key_twice) == [("path", "name", "unique")], key_twice.text
        missing = await client.call("POST", "/shelves/box/999999999")
        assert said(missing) == (404, "E_NOT_FOUND", "shelf not found"), missing.text
        assert (await client.call("POST", f"/shelves/box/{shelf}")).status == 200
        used = await client.call("POST", f"/shelves/drop/{shelf}")
        assert said(used)[:2] == (409, "E_CONFLICT"), used.text
        assert named(missing) == [("path", "shelf", "not_found")], missing.text
        assert named(used) == [("path", "id", "in_use")], used.text
        over = await client.call("POST", f"/shelves/more/{shelf}/{MOST}")
        # SQLite makes a number with a point of it, which the column keeps.
        if backend == "postgres":
            assert said(over)[:2] == (422, "E_VALIDATION"), over.text
            # `@on_error(Invalid)` also words what a database refuses.
            assert over.json["error"]["message"].startswith("worded: "), over.text
            straight = await client.call("POST", f"/shelves/straight/{shelf}/{MOST}")
            assert straight.status == 422, straight.text
            assert straight.json["error"]["message"].startswith("worded: "), straight.text
        for reply in (used, missing, over):
            assert SECRET not in reply.text and "errors_" not in reply.text and "SELECT" not in reply.text, reply.text
