"""`@db` functions of a repo: they are loaded, and every handler that reaches the
repo runs in a transaction.

Needs PostgreSQL: VECTOR2_TEST_DB is the address for `psql`, and
VECTOR2_TEST_DB_CONFIG the lines of `[db]` for the same database."""

import os
import subprocess

import pytest

from vector2 import App, Inject, command, query, repo, service, unit
from vector2.errors import NotFound

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
if not ADDRESS:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, key  # noqa: E402

LINES = os.environ["VECTOR2_TEST_DB_CONFIG"]
CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres"]
[db]
{LINES}
"""
TABLE = """
drop table if exists feature_note;
create table feature_note (id bigserial primary key, name text not null);
"""


class Note(Model, table="feature_note"):
    id: int = key()
    name: str


@repo
class Notes:
    @db
    def create(self, name: str) -> Note:
        return add(Note(name=name))

    @db
    def named(self, name: str) -> list[Note]:
        return find(Note, where=[Note.name == name], order=Note.id, limit=10)


@service
class Writer:
    notes: Notes

    async def half(self, name: str) -> None:
        await self.notes.create(name)
        raise NotFound("stop after the first write")


@unit
class Through:
    writer: Writer

    @command(path="/{name}", public=True)
    async def fail(self, name: str) -> int:
        await self.writer.half(name)
        return 0


@unit
class Asked:
    @command(path="/{name}", public=True)
    async def fail(self, name: str, writer: Inject[Writer]) -> int:
        await writer.half(name)
        return 0

    @query(public=True)
    async def count(self, name: str, notes: Inject[Notes]) -> int:
        return len(await notes.named(name))


@pytest.fixture(autouse=True)
def table():
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-q", "-c", TABLE], check=True)


@pytest.mark.parametrize("path", ["/through/one", "/asked/one"])
async def test_a_failed_command_that_reaches_a_repo_rolls_back(serving, path):
    async with serving(App(Through, Asked, config=CONFIG)) as (client, _):
        assert (await client.call("POST", path)).status == 404
        assert (await client.call("GET", "/asked/count?name=one")).json == 0
