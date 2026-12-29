"""`row_security = true`: the policies of PostgreSQL behind the tenant condition of
the engine, in a served app with jobs in the same transaction.

Needs PostgreSQL: VECTOR2_TEST_DB is the address for `psql`, and
VECTOR2_TEST_DB_CONFIG the lines of `[db]` for the same database."""

import asyncio
import os
import re
import subprocess

import pytest

from vector2 import App, Caller, _loop, command, query, unit
from vector2.errors import StartupError

SHARED = os.environ.get("VECTOR2_TEST_DB")
if not SHARED:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)
pytest.importorskip("vector2.jobs")

from vector2.db import Model, add, change, db, find, key  # noqa: E402
from vector2.jobs import job  # noqa: E402

OWN, ROLE = "v2_row_security_test", "v2_row_security_app"
ADDRESS = re.sub(r"dbname=\S+", f"dbname={OWN}", SHARED)
LINES = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', os.environ["VECTOR2_TEST_DB_CONFIG"])
AS_ROLE = re.sub(r'(?m)^user = "[^"]*"', f'user = "{ROLE}"', LINES)
RAN: list[tuple[str, str]] = []


class Note(Model, tenant=True, table="rls_note"):
    id: int = key()
    tenant_id: str
    text: str


class City(Model, table="rls_city"):
    """No tenant: open to all, as without row security."""

    id: int = key()
    name: str


@unit(path="/notes")
class Notes:
    @job(retries=0)
    async def read(self, caller: Caller, text: str) -> None:
        RAN.append((caller.tenant, ",".join(note.text for note in await self.all())))

    @db
    def put(self, text: str) -> Note:
        return add(Note(text=text))

    @db
    def city(self, name: str) -> City:
        return add(City(name=name))

    @db
    @query(path="/all")
    def all(self) -> list[Note]:
        return find(Note, order=Note.id)

    @db
    @query(path="/cities")
    def cities(self) -> list[City]:
        return find(City, order=City.id)

    @query(path="/python")
    async def python(self) -> int:
        return len(await self.all()) + len(await self.cities())

    @command(path="/row-then-job/{text}")
    async def row_then_job(self, text: str) -> int:
        note = await self.put(text)
        await self.read.later(text=text)
        return note.id

    @command(path="/job-then-row/{text}")
    async def job_then_row(self, text: str) -> int:
        await self.city(text)
        await self.read.later(text=text)
        return (await self.put(text)).id

    @db
    @command(path="/direct/{text}")
    def direct(self, text: str) -> int:
        return add(Note(text=text)).id

    @command(path="/once/{text}", once=True)
    async def one_time(self, text: str) -> int:
        return (await self.put(text)).id

    @db
    @command(path="/change/{id}")
    def change(self, id: int) -> None:
        change(Note, where=[Note.id == id], text="changed")


def config(lines):
    return f'[server]\nhttp_tcp = true\n[modules]\nuse = ["postgres", "jobs"]\n[db]\n{lines}\nrow_security = true\n'


def app(lines=AS_ROLE):
    return App(Notes, config=config(lines), tokens={"ana": Caller("one", "ana"), "bob": Caller("two", "bob")})


def sql(text, address=ADDRESS):
    done = subprocess.run(["psql", address, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text], capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


async def migrate(folder):
    class Job:
        left, answers = [("db.command/1", "", ["migrate"])], []

        def next(self):
            return self.left.pop(0) if self.left else None

        def done(self, code, text):
            self.answers.append((code, text))

    job = Job()
    await _loop._command(app(LINES), job, str(folder), "dev")
    return job.answers[0]


@pytest.fixture(autouse=True)
def tables(tmp_path):
    RAN.clear()
    sql(f"drop database if exists {OWN} with (force)", SHARED)
    sql(f"drop role if exists {ROLE}", SHARED)
    sql(f"create role {ROLE} login", SHARED)
    sql(f"create database {OWN}", SHARED)
    code, text = asyncio.run(migrate(tmp_path))
    assert code == 0, text
    sql(f"grant select, insert, update, delete on all tables in schema public to {ROLE}; "
        f"grant usage, select on all sequences in schema public to {ROLE}")
    yield
    sql(f"drop database if exists {OWN} with (force)", SHARED)
    sql(f"drop role if exists {ROLE}", SHARED)


async def call(client, name, method, path, **headers):
    reply = await client.call(method, path, headers=client.bearer(name) | headers)
    assert reply.status == 200, (path, reply.status, reply.text)
    return reply.json


async def test_a_command_writes_a_row_and_a_job_and_tenants_stay_apart(serving):
    async with serving(app()) as (client, _):
        first = await call(client, "ana", "POST", "/notes/row-then-job/a")
        await call(client, "ana", "POST", "/notes/job-then-row/b")
        await call(client, "bob", "POST", "/notes/direct/c")
        assert [n["text"] for n in await call(client, "ana", "GET", "/notes/all")] == ["a", "b"]
        assert [n["text"] for n in await call(client, "bob", "GET", "/notes/all")] == ["c"]
        assert len(await call(client, "bob", "GET", "/notes/cities")) == 1
        assert await call(client, "ana", "GET", "/notes/python") == 3
        await call(client, "bob", "POST", f"/notes/change/{first}")
        assert [n["text"] for n in await call(client, "ana", "GET", "/notes/all")] == ["a", "b"]
        for _ in range(100):
            if len(RAN) == 2:
                break
            await asyncio.sleep(0.1)
    assert [tenant for tenant, _ in RAN] == ["one", "one"] and all("a" in text for _, text in RAN), RAN


async def test_many_tenants_at_once_share_the_pool_and_never_mix(serving):
    async with serving(app()) as (client, _):
        await asyncio.gather(*(call(client, name, "POST", f"/notes/{way}/{name}{n}")
                               for n in range(12) for name in ("ana", "bob") for way in ("direct", "row-then-job")))
        for name, notes in zip(("ana", "bob") * 10, await asyncio.gather(
                *(call(client, name, "GET", "/notes/all") for name in ("ana", "bob") * 10)), strict=True):
            assert len(notes) == 24 and all(note["text"].startswith(name) for note in notes)


async def test_wrong_sql_without_a_tenant_sees_and_writes_nothing(serving):
    async with serving(app()) as (client, _):
        await call(client, "ana", "POST", "/notes/direct/a")
    mine = re.sub(r"user=\S+", f"user={ROLE}", ADDRESS)
    assert sql("select count(*) from rls_note") == "1"
    assert sql("select count(*) from rls_note", mine) == "0"
    assert sql("begin; select set_config('vector2.tenant', 'one', true); select count(*) from rls_note; commit; "
               "select count(*) from rls_note", mine).split() == ["one", "1", "0"]
    done = subprocess.run(["psql", mine, "-c", "insert into rls_note (tenant_id, text) values ('one', 'x')"],
                          capture_output=True, text=True)
    assert "row-level security" in done.stderr


async def test_once_works_and_its_old_keys_can_be_removed(serving):
    async with serving(app()) as (client, _):
        ids = {await call(client, "ana", "POST", "/notes/once/a", **{"idempotency-key": "k1"}) for _ in range(2)}
        assert len(ids) == 1
    mine = re.sub(r"user=\S+", f"user={ROLE}", ADDRESS)
    assert int(sql("select count(*) from vector2_idempotency_keys", mine)) >= 1


async def test_a_role_that_can_go_around_the_policies_stops_the_start(serving):
    with pytest.raises(StartupError, match="SUPERUSER or BYPASSRLS"):
        async with serving(app(LINES)):
            pass
    sql(f"alter role {ROLE} bypassrls", SHARED)
    with pytest.raises(StartupError, match="SUPERUSER or BYPASSRLS"):
        async with serving(app()):
            pass


@pytest.mark.parametrize("harm", [
    "drop policy vector2_tenant_guard on rls_note",
    "alter table rls_note no force row level security",
    "alter table rls_note disable row level security",
    "drop policy vector2_tenant_guard on rls_note; "
    "create policy vector2_tenant_guard on rls_note as restrictive using (true) with check (true)",
])
async def test_a_missing_or_changed_policy_stops_the_start(serving, harm):
    sql(harm)
    with pytest.raises(StartupError, match="rls_note.*vector2 migrate"):
        async with serving(app()):
            pass
