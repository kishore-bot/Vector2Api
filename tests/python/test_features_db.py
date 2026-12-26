"""`@db` functions of a repo: they are loaded, and every handler that reaches the
repo runs in a transaction.

Needs PostgreSQL: VECTOR2_TEST_DB is the address for `psql`, and
VECTOR2_TEST_DB_CONFIG the lines of `[db]` for the same database."""

import os
import subprocess
import sys
import types

import pytest

from vector2 import (
    App, Call, Caller, Inject, command, guard, on_start, provider, query, repo, service, unit,
)
from vector2.errors import NotFound, StartupError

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
drop table if exists feature_note, feature_owned;
create table feature_note (id bigserial primary key, name text not null);
create table feature_owned (id bigserial primary key, name text not null, tenant_id text not null);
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


LEDGER = """
from typing import Protocol
from vector2 import Feature, command, contract, service
from vector2.errors import NotFound, StartupError
from test_features_db import Notes

@contract
class Ledger(Protocol):
    @command
    async def half(self, name: str) -> None: ...

@service
class LedgerService(Ledger):
    notes: Notes

    async def half(self, name: str) -> None:
        await self.notes.create(name)
        raise NotFound("stop after the first write")

made = Feature(LedgerService)
"""


async def test_a_contract_call_has_a_scope_of_its_own(serving, monkeypatch):
    """The caller uses no database itself; the service behind the contract does."""
    ledger = types.ModuleType("ledger")
    monkeypatch.setitem(sys.modules, "ledger", ledger)
    exec(compile(LEDGER, "ledger.py", "exec"), ledger.__dict__)

    @unit
    class Caller:
        @command(path="/{name}", public=True)
        async def fail(self, name: str, ledger_of: Inject[ledger.Ledger]) -> int:
            await ledger_of.half(name)
            return 0

    async with serving(App(Caller, Asked, ledger.made, config=CONFIG)) as (client, _):
        assert (await client.call("POST", "/caller/one")).status == 404
        assert (await client.call("GET", "/asked/count?name=one")).json == 0


class Owned(Model, tenant=True, table="feature_owned"):
    id: int = key()
    name: str
    tenant_id: str


@repo
class Things:
    @db
    def create(self, name: str) -> Owned:
        return add(Owned(name=name))

    @db
    def named(self, name: str) -> list[Owned]:
        return find(Owned, where=[Owned.name == name], order=Owned.id, limit=10)


STORE = """
import asyncio
from typing import Protocol
from vector2 import Feature, command, contract, query, service
from test_features_db import Notes, Things

@contract
class Store(Protocol):
    @command
    async def keep(self, name: str) -> None: ...
    @command
    async def slow(self, name: str) -> None: ...
    @query
    async def count(self, name: str) -> int: ...

@service
class StoreService(Store):
    things: Things
    notes: Notes

    async def keep(self, name: str) -> None:
        await self.things.create(name)

    async def slow(self, name: str) -> None:
        await self.notes.create(name)
        await asyncio.sleep(5)

    async def count(self, name: str) -> int:
        return len(await self.things.named(name))

made = Feature(StoreService)
"""
TOKENS = {"a": Caller("one", "ann")}


def store(monkeypatch) -> types.ModuleType:
    made = types.ModuleType("store")
    monkeypatch.setitem(sys.modules, "store", made)
    exec(compile(STORE, "store.py", "exec"), made.__dict__)
    return made


async def test_the_tenant_and_the_commit_of_a_call(serving, monkeypatch):
    """The handler has no `@db` of its own: the tenant reaches the service, and
    what the call wrote stays when the caller fails after it."""
    module = store(monkeypatch)

    @unit
    class Keeper:
        @command(path="/{name}")
        async def fail(self, name: str, things: Inject[module.Store]) -> int:
            await things.keep(name)
            raise NotFound("after the call")

        @query
        async def count(self, name: str, things: Inject[module.Store]) -> int:
            return await things.count(name)

    app = App(Keeper, module.made, tokens=TOKENS, config=CONFIG)
    async with serving(app) as (client, _):
        ann = client.bearer("a")
        assert (await client.call("POST", "/keeper/one", None, ann)).status == 404
        assert (await client.call("GET", "/keeper/count?name=one", None, ann)).json == 1


async def test_a_start_hook_has_no_tenant(serving, monkeypatch):
    module = store(monkeypatch)

    @unit
    class Warm:
        things: module.Store

        @on_start
        async def warm(self):
            await self.things.count("one")

    with pytest.raises(StartupError, match="tenant"):
        async with serving(App(Warm, module.made, config=CONFIG)):
            pass


async def test_a_cancelled_call_is_rolled_back(serving, monkeypatch):
    module = store(monkeypatch)

    @unit
    class Waits:
        @command(path="/{name}", public=True)
        async def slow(self, name: str, things: Inject[module.Store]) -> int:
            await things.slow(name)
            return 0

    config = CONFIG + "[limits]\nrequest_deadline = 0.5\n"
    async with serving(App(Waits, Asked, module.made, config=config)) as (client, _):
        assert (await client.call("POST", "/waits/one")).status == 504
        assert (await client.call("GET", "/asked/count?name=one")).json == 0


class Visit:
    pass


@provider(scope="request")
async def visit(notes: Notes) -> Visit:
    """A provider that writes, which a @query must not allow."""
    await notes.create("sneaked")
    return Visit()


@unit
class Peek:
    @query(public=True)
    async def waiting(self, visit: Inject[Visit]) -> int:
        return 0

    @query(public=True)
    def plain(self, visit: Inject[Visit]) -> int:
        return 0


@pytest.mark.parametrize("path", ["/peek/waiting", "/peek/plain"])
async def test_a_provider_of_a_query_cannot_write(serving, path):
    app = App(Peek, Asked, provide=[visit], config=CONFIG)
    async with serving(app) as (client, _):
        assert (await client.call("GET", path)).status != 200
        assert (await client.call("GET", "/asked/count?name=sneaked")).json == 0


@guard
class Reads:
    notes: Notes

    async def allow(self, call: Call) -> bool:
        return not await self.notes.named("blocked")


@guard
class Writes:
    notes: Notes

    async def allow(self, call: Call) -> bool:
        await self.notes.create("by a guard")
        return True


@unit(guards=(Reads,))
class Read:
    @command(public=True)
    async def touch(self) -> int:
        return 1


@unit(guards=(Writes,))
class Written:
    @command(public=True)
    async def touch(self) -> int:
        return 1


async def test_a_guard_reads_and_never_writes(serving):
    async with serving(App(Read, Written, Asked, config=CONFIG)) as (client, _):
        assert (await client.call("POST", "/read/touch")).status == 200
        # The refusal of the write is an error of the engine, so the guard says it.
        assert (await client.call("POST", "/written/touch")).status != 200
        assert (await client.call("GET", "/asked/count?name=by%20a%20guard")).json == 0
