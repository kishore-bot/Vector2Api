"""`Model(audit=True)`: the audit log of a served app on PostgreSQL.

Needs PostgreSQL: VECTOR2_TEST_DB is the address for `psql`, and
VECTOR2_TEST_DB_CONFIG the lines of `[db]` for the same database."""

import asyncio
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import uuid
from typing import Annotated

import pytest

from vector2 import App, Caller, Inject, _loop, command, query, unit
from vector2.errors import NotFound, StartupError

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
if not ADDRESS:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)

from vector2.db import (  # noqa: E402
    Deleted, Encrypted, Model, Person, Ref, add, change, db, find, key, remove,
)

# Importing `userdata` makes every later app of the process need that module, so
# its start hook is taken back here and lent to each test of this file.
_before = list(_loop.on_open)
from vector2.userdata import Userdata, _databases  # noqa: E402

# Another file may have imported it first.
for _hook in [hook for hook in _loop.on_open if hook not in _before]:
    _loop.on_open.remove(_hook)

SHARED = ADDRESS
# A database of its own, beside the shared one: each test drops and makes it.
OWN = "v2_audit_log_test"
ADDRESS = re.sub(r"dbname=\S+", f"dbname={OWN}", SHARED)
LINES = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', os.environ["VECTOR2_TEST_DB_CONFIG"])
CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres", "jobs", "userdata"]
[db]
{LINES}
"""
TOKENS = {
    "ana": Caller("one", "ana", ("userdata:others",)),
    "bob": Caller("two", "bob"),
    "cat": Caller("one", "cat"),
}


class Folder(Model, tenant=True, table="audit_folder"):
    """Not audited: a removal of it removes audited orders."""

    id: int = key()
    tenant_id: str
    name: str


class Order(Model, tenant=True, audit=True, table="audit_order"):
    id: uuid.UUID = key()
    tenant_id: str
    total: int
    owner: Annotated[str, Person(erase="delete")]
    note: Annotated[str | None, Encrypted(search=True)] = None
    folder: Annotated[int | None, Ref(Folder, on_delete="cascade")] = None
    gone: Deleted = None


class Plain(Model, tenant=True, table="audit_plain"):
    id: int = key()
    tenant_id: str
    name: str


@unit(path="/orders")
class Orders:
    @db
    @command(path="/direct/{total}/{owner}")
    def direct(self, total: int, owner: str) -> uuid.UUID:
        made = add(Order(total=total, owner=owner, note="do not print"))
        return made.id

    @db
    def put(self, total: int, owner: str, folder: int | None) -> uuid.UUID:
        made = add(Order(total=total, owner=owner, folder=folder))
        return made.id

    @command(path="/python/{total}")
    async def through_python(self, total: int) -> uuid.UUID:
        return await self.put(total, "ana", None)

    @command(path="/twice")
    async def twice(self) -> uuid.UUID:
        await self.put(1, "cat", None)
        return await self.put(2, "cat", None)

    @command(path="/half")
    async def half(self) -> uuid.UUID:
        await self.put(1, "cat", None)
        raise NotFound("stop after the write")

    @db
    @command(path="/change/{id}/{total}")
    def set_total(self, id: uuid.UUID, total: int) -> None:
        change(Order, where=[Order.id == id], total=total)

    @db
    @command(path="/bulk/{over}")
    def bulk(self, over: int) -> None:
        change(Order, where=[Order.total >= over], total=Order.total + 1)

    @db
    @command(path="/drop/{over}")
    def drop(self, over: int) -> None:
        remove(Order, where=[Order.total >= over])

    @db
    @command(path="/folder/{name}")
    def folder(self, name: str) -> int:
        return add(Folder(name=name)).id

    @command(path="/in/{folder}")
    async def in_folder(self, folder: int) -> uuid.UUID:
        return await self.put(5, "cat", folder)

    @db
    @command(path="/unfolder/{id}")
    def unfolder(self, id: int) -> None:
        remove(Folder, where=[Folder.id == id])

    @db
    @command(path="/plain/{name}")
    def plain(self, name: str) -> int:
        return add(Plain(name=name)).id

    @db
    @query(path="/all")
    def all(self) -> list[Order]:
        return find(Order, order=Order.id)


@unit(path="/person")
class Me:
    @command(path="/erase/{user}")
    async def erase(self, user: str, data: Inject[Userdata]) -> str:
        plan = await data.plan(user)
        return await data.erase(user, plan.digest)

    @query(path="/status/{request}")
    async def status(self, request: str, data: Inject[Userdata]) -> str:
        return (await data.status(request)).state

    @query(path="/export/{user}")
    async def export(self, user: str, data: Inject[Userdata]) -> list[str]:
        rows, after = [], None
        while True:
            block = await data.export(user, after=after)
            rows += [f"{table.table} {row}" for table in block.tables for row in table.rows]
            if (after := block.next) is None:
                return rows


class _Job:
    def __init__(self, words):
        self.left = [("db.command/1", "", words)]
        self.answers = []

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        self.answers.append((code, text))


async def command_line(folder, *words, flavor="dev"):
    job = _Job(list(words))
    await _loop._command(app(), job, str(folder), flavor)
    return job.answers[0]


# The folder of the app of this test: its `vector.toml` and its secrets.
_folder = []


def app():
    """The app of the folder, so that it reads the secrets that stand there."""
    folder = _folder[0]
    (folder / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (folder / "make_app.py").write_text(
        "from vector2 import App\n\n\ndef make(*units, **options):\n    return App(*units, **options)\n",
        encoding="utf-8",
    )
    spec = importlib.util.spec_from_file_location(f"make_app_{folder.name}", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make(Orders, Me, tokens=TOKENS)


def sql(text):
    done = subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text],
                          check=True, capture_output=True, text=True)
    return done.stdout.strip()


def entries(tenant, columns="seq,model,action,key,actor,changes"):
    return [line.split("|") for line in sql(
        f"select {columns} from v2_audit where tenant='{tenant}' order by seq").splitlines()]


@pytest.fixture(autouse=True)
def tables(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    _folder[:] = [tmp_path]
    # 32 bytes, base64: only for this test.
    secrets = [sys.executable, "-m", "vector2", "secrets"]
    keys = tmp_path / ".vector" / "keys"
    keys.mkdir(parents=True)
    (keys / "dev.key").write_text("vector-key-1:MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=\n", encoding="utf-8")
    (keys / "dev.key").chmod(0o600)
    subprocess.run([*secrets, "set", "db.encryption_key"], check=True, cwd=tmp_path, text=True,
                   input="MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=\n")
    for text in (f"drop database if exists {OWN} with (force)", f"create database {OWN}"):
        subprocess.run(["psql", SHARED, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)
    code, text = asyncio.run(command_line(tmp_path, "migrate"))
    assert code == 0, text


async def post(client, name, path):
    reply = await client.call("POST", path, headers=client.bearer(name))
    return reply


async def test_both_ways_log_the_caller_and_each_tenant_has_its_chain(serving, tmp_path):
    async with serving(app()) as (client, _):
        one = (await post(client, "ana", "/orders/direct/10/ana")).json
        assert (await post(client, "ana", "/orders/python/11")).status == 200
        await post(client, "bob", "/orders/direct/20/bob")
        assert (await post(client, "cat", f"/orders/change/{one}/12")).status == 200
        # The same value again writes a row that did not change: no entry.
        await post(client, "cat", f"/orders/change/{one}/12")
    mine = entries("one")
    assert [(seq, action, actor) for seq, _, action, _, actor, _ in mine] == [
        ("1", "add", "ana"), ("2", "add", "ana"), ("3", "change", "cat")]
    assert entries("two")[0][0] == "1" and entries("two")[0][4] == "bob"
    changed = json.loads(mine[2][5])
    assert changed == {"before": {"total": 10}, "after": {"total": 12}}
    added = json.loads(mine[0][5])["after"]
    assert added["note"] == "[encrypted]" and "note_blind" not in added
    assert "do not print" not in "".join(sum(mine, []))
    code, text = await command_line(tmp_path, "audit", "verify")
    assert code == 0 and "every chain holds" in text and "tenant one: 3 entries" in text, text
    code, text = await command_line(tmp_path, "audit", "list", "--tenant", "one", "--model", "Order",
                                    "--key", str(one))
    assert code == 0 and len(text.splitlines()) == 2, text


async def test_a_rollback_leaves_no_entry_and_two_calls_of_a_command_both_log(serving):
    async with serving(app()) as (client, _):
        assert (await post(client, "cat", "/orders/half")).status == 404
        assert entries("one") == []
        assert (await post(client, "cat", "/orders/twice")).status == 200
    assert [(row[0], row[4]) for row in entries("one")] == [("1", "cat"), ("2", "cat")]


async def test_bulk_writes_cascades_and_soft_removes_log_every_row(serving, tmp_path):
    async with serving(app()) as (client, _):
        folder = (await post(client, "ana", "/orders/folder/a")).json
        for total in (1, 2, 3):
            await post(client, "ana", f"/orders/direct/{total}/ana")
        await post(client, "cat", f"/orders/in/{folder}")
        assert (await post(client, "cat", "/orders/bulk/2")).status == 200
        # Soft delete: an update of the table, `remove` in the log.
        assert (await post(client, "cat", "/orders/drop/4")).status == 200
        # A removal of the folder, which is not audited, removes an audited row.
        assert (await post(client, "bob", f"/orders/unfolder/{folder}")).status == 200
        assert (await post(client, "ana", f"/orders/unfolder/{folder}")).status == 200
    actions = [(row[2], row[4]) for row in entries("one")]
    assert actions == [("add", "ana")] * 3 + [("add", "cat")] + [("change", "cat")] * 3 \
        + [("remove", "cat")] * 2 + [("remove", "ana")], actions
    assert (await command_line(tmp_path, "audit", "verify"))[0] == 0


async def test_two_writers_at_once_keep_one_chain_without_a_gap(serving, tmp_path):
    async with serving(app()) as (client, _):
        replies = await asyncio.gather(*(post(client, name, f"/orders/direct/{n}/x")
                                         for n in range(30) for name in ("ana", "cat")))
        assert {reply.status for reply in replies} == {200}
    assert [row[0] for row in entries("one")] == [str(n) for n in range(1, 61)]
    code, text = await command_line(tmp_path, "audit", "verify")
    assert code == 0 and "tenant one: 60 entries" in text, text


@pytest.mark.parametrize("tamper, found", [
    ("update v2_audit set changes = '{}' where tenant='one' and seq=2", "values of the entry were changed"),
    ("update v2_audit set actor = 'eve' where tenant='one' and seq=2", "user of the entry was changed"),
    ("delete from v2_audit where tenant='one' and seq=2", "before this one is missing"),
    ("delete from v2_audit where tenant='one' and seq=3", "newest entries are missing"),
    ("update v2_audit set changes = null, what_salt = null where tenant='one' and seq=2",
     "blanked without an erase"),
])
async def test_a_changed_or_removed_entry_is_found(serving, tmp_path, tamper, found):
    async with serving(app()) as (client, _):
        for total in (1, 2, 3):
            await post(client, "ana", f"/orders/direct/{total}/ana")
    with pytest.raises(subprocess.CalledProcessError):
        sql(tamper)
    sql(f"alter table v2_audit disable trigger v2_audit_keep; {tamper}; "
        "alter table v2_audit enable trigger v2_audit_keep")
    code, text = await command_line(tmp_path, "audit", "verify", "--tenant", "one")
    assert code == 3 and found in text, text


async def test_an_erase_blanks_the_person_and_the_chain_still_holds(serving, tmp_path):
    async with serving(app()) as (client, _):
        mine = (await post(client, "cat", "/orders/direct/7/cat")).json
        other = (await post(client, "cat", "/orders/direct/8/ana")).json
        # A row of cat that is gone before the erase: its values are in the log.
        await post(client, "cat", "/orders/direct/99/cat")
        await post(client, "cat", "/orders/drop/99")
        exported = (await client.call("GET", "/person/export/cat", headers=client.bearer("ana"))).json
        assert any(row.startswith("db.v2_audit ") for row in exported), exported
        started = await post(client, "ana", "/person/erase/cat")
        assert started.status == 200, started.text
        for _ in range(200):
            state = (await client.call("GET", f"/person/status/{started.json}",
                                       headers=client.bearer("ana"))).json
            if state not in ("queued", "running", "new", "waiting"):
                break
            await asyncio.sleep(0.1)
        assert state == "done", state
    rows = entries("one", "seq,action,key,actor,changes,subjects")
    assert not [row for row in rows if row[3] == "cat" or "cat" in row[4] or "cat" in row[5]], rows
    # What cat did to the row of ana stays, without the name.
    assert any(row[2] == str(other) and '"total": 8' in row[4] for row in rows), rows
    assert not any(row[2] == str(mine) and row[4] for row in rows if row[1] != "erase"), rows
    code, text = await command_line(tmp_path, "audit", "verify")
    assert code == 0, text


async def test_a_database_that_was_not_migrated_refuses_the_write(serving, tmp_path):
    triggers = "select count(*) from pg_trigger where tgname like 'v2\\_audit\\_w%'"
    assert sql(triggers) == "3"
    with pytest.raises(subprocess.CalledProcessError):
        sql("truncate v2_audit")
    sql("alter table v2_audit disable trigger v2_audit_at_commit")
    code, text = await command_line(tmp_path, "status")
    assert "vector2.audit" in text, text
    assert (await command_line(tmp_path, "migrate"))[0] == 0
    sql("alter table audit_order disable trigger all")
    code, text = await command_line(tmp_path, "status")
    assert "Module steps that are not applied" in text and "vector2.audit" in text, text
    code, text = await command_line(tmp_path, "migrate")
    assert code == 0, text
    assert sql("select count(*) from pg_trigger where tgname like 'v2\\_audit\\_w%' and tgenabled = 'O'") == "3"
    # Outside dev a start refuses a database that lacks a trigger.
    keys = tmp_path / ".vector" / "keys"
    (keys / "release.key").write_bytes((keys / "dev.key").read_bytes())
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", "db.encryption_key", "--flavor", "release"],
                   check=True, cwd=tmp_path, text=True, input="MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=\n")
    assert (await command_line(tmp_path, "start", flavor="release"))[0] == 0
    for name in sql("select tgname from pg_trigger where tgname like 'v2\\_audit\\_wa%'").split():
        sql(f"drop trigger {name} on audit_order")
    assert sql(triggers) == "2"
    code, text = await command_line(tmp_path, "start", flavor="release")
    assert code != 0 and "vector2.audit" in text, (code, text)
    code, text = await command_line(tmp_path, "migrate")
    assert code == 0 and sql(triggers) == "3", text
    sql("do $$ declare f record; begin for f in select oid::regprocedure as n from pg_proc "
        "where proname like 'v2\\_audit\\_%run\\_%' loop execute 'drop function ' || f.n; end loop; end $$")
    async with serving(app()) as (client, _):
        assert (await post(client, "ana", "/orders/direct/1/ana")).status >= 500
        # A model that is not audited needs none of it.
        assert (await post(client, "ana", "/orders/plain/x")).status == 200
    assert sql("select count(*) from audit_order") == "0"


async def test_without_audit_the_triggers_go_and_the_entries_stay(serving, tmp_path):
    async with serving(app()) as (client, _):
        await post(client, "ana", "/orders/direct/1/ana")
    import dataclasses

    from vector2.db import schema
    from vector2.db.model import decl_of

    before = decl_of(Order)
    Order.__vector_model__ = dataclasses.replace(before, audit=False)
    try:
        schema.spec_of.cache_clear()
        code, text = await command_line(tmp_path, "migrate")
        assert code == 0, text
        assert sql("select count(*) from pg_trigger where tgname like 'v2\\_audit\\_w%'") == "0"
        async with serving(app()) as (client, _):
            assert (await post(client, "ana", "/orders/direct/2/ana")).status == 200
    finally:
        Order.__vector_model__ = before
        schema.spec_of.cache_clear()
    assert len(entries("one")) == 1


async def test_an_app_user_of_its_own_has_no_right_on_the_log(serving, tmp_path, monkeypatch):
    owner = re.search(r'(?m)^user = "([^"]*)"', CONFIG).group(1)
    sql("do $$ begin create role v2_audit_app login; exception when duplicate_object then null; end $$")
    # The command grants to this user; `migrate_user` owns the tables.
    split = CONFIG.replace(f'user = "{owner}"', f'user = "v2_audit_app"\nmigrate_user = "{owner}"')
    monkeypatch.setattr(sys.modules[__name__], "CONFIG", split)
    # Empty again, so that every table is made, and granted, by this migration.
    sql("drop schema public cascade; create schema public; grant usage on schema public to public")
    shutil.rmtree(tmp_path / "migrations", ignore_errors=True)
    code, text = await command_line(tmp_path, "migrate")
    assert code == 0, text
    async with serving(app()) as (client, _):
        assert (await post(client, "cat", "/orders/direct/7/cat")).status == 200
        assert (await post(client, "cat", "/orders/python/8")).status == 200
        exported = await client.call("GET", "/person/export/cat", headers=client.bearer("ana"))
        assert exported.status == 200 and any(row.startswith("db.v2_audit ") for row in exported.json), exported.text

    def as_app(text):
        address = re.sub(r"user=\S+", "user=v2_audit_app", ADDRESS)
        return subprocess.run(["psql", address, "-v", "ON_ERROR_STOP=1", "-qtAc", text], capture_output=True, text=True)

    for text in ("select * from v2_audit", "update v2_audit set actor = 'x'", "delete from v2_audit_heads",
                 "select public.v2_audit_add('one','x','add','1',null,null,null,null)"):
        done = as_app(text)
        assert done.returncode != 0 and "permission denied" in done.stderr, (text, done.stderr)
    assert as_app("select public.v2_audit_forget('one', 'nobody')").stdout.strip() == "0"
    sql("do $$ begin create role v2_audit_other login; exception when duplicate_object then null; end $$")
    done = subprocess.run(
        ["psql", re.sub(r"user=\S+", "user=v2_audit_other", ADDRESS), "-qtAc",
         "select public.v2_audit_of_person('one', 'cat', 0)"], capture_output=True, text=True)
    assert "permission denied" in done.stderr, done.stdout


class Kept(Model, tenant=True, audit=True, table="audit_kept"):
    id: int = key()
    tenant_id: str
    name: str


@unit(path="/kept")
class Lite:
    @db
    @command(path="/{name}")
    def put(self, name: str) -> int:
        return add(Kept(name=name)).id


async def test_another_database_refuses_audit_at_the_start(serving, tmp_path):
    pytest.importorskip("vector2.sqlite")
    config = f'''[server]
http_tcp = true
[modules]
use = ["sqlite"]
[db]
kind = "sqlite"
name = "{(tmp_path / "lite.db").as_posix()}"
'''
    with pytest.raises(StartupError, match="audit=True does not work on"):
        async with serving(App(Lite, tokens=TOKENS, config=config)):
            pass
