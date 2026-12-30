"""Export and erase of a person on PostgreSQL, with and without `row_security`.
The rows are read with `psql` as the owner of the tables, not through the app.
Tenant "two" has a user with the same id, and keeps everything.

Needs PostgreSQL: VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG (tests/fixtures.sh)."""

import asyncio
import os
import re
import subprocess
from typing import Annotated

import pytest

from vector2 import App, Caller, Inject, _loop, command, query, unit

SHARED = os.environ.get("VECTOR2_TEST_DB")
if not SHARED:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)
pytest.importorskip("vector2.jobs")

from vector2.db import Model, Person, Personal, Ref, db, find, key  # noqa: E402

# Importing `userdata` makes every later app of the process need that module, so
# its start hook is taken back here and lent to each test of this file. Another
# file may have imported it first.
_before = list(_loop.on_open)
from vector2.userdata import Userdata, _databases  # noqa: E402

for _hook in [hook for hook in _loop.on_open if hook not in _before]:
    _loop.on_open.remove(_hook)

OWN, ROLE = "v2_userdata_rls_test", "v2_userdata_rls_app"
ADDRESS = re.sub(r"dbname=\S+", f"dbname={OWN}", SHARED)
LINES = re.sub(r'(?m)^name = "[^"]*"', f'name = "{OWN}"', os.environ["VECTOR2_TEST_DB_CONFIG"])
AS_ROLE = re.sub(r'(?m)^user = "[^"]*"', f'user = "{ROLE}"', LINES)
TOKENS = {"ana": Caller("one", "ana", ("userdata:others",))}


class Order(Model, tenant=True, audit=True, table="pr_order"):
    id: int = key()
    tenant_id: str
    note: str
    owner: Annotated[str, Person(erase="delete")]


class Line(Model, tenant=True, table="pr_line"):
    id: int = key()
    tenant_id: str
    order_id: Annotated[int, Ref(Order), Person(erase="delete")]


class Account(Model, tenant=True, table="pr_account"):
    id: int = key()
    tenant_id: str
    user_id: Annotated[str | None, Person(erase="blank")]
    email: Annotated[str | None, Personal()]


class Invoice(Model, tenant=True, table="pr_invoice"):
    id: int = key()
    tenant_id: str
    user_id: Annotated[str, Person(erase="keep", reason="tax law")]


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


@unit(path="/rows")
class Rows:
    """An app knows the models that its `@db` work uses."""

    @db
    @query(path="/orders")
    def orders(self) -> list[Order]:
        return find(Order, order=Order.id)

    @db
    @query(path="/lines")
    def lines(self) -> list[Line]:
        return find(Line, order=Line.id)

    @db
    @query(path="/accounts")
    def accounts(self) -> list[Account]:
        return find(Account, order=Account.id)

    @db
    @query(path="/invoices")
    def invoices(self) -> list[Invoice]:
        return find(Invoice, order=Invoice.id)


def app(lines, row_security):
    config = (f'[server]\nhttp_tcp = true\n[modules]\nuse = ["postgres", "jobs", "userdata"]\n'
              f"[db]\n{lines}\nrow_security = {str(row_security).lower()}\n")
    return App(Me, Rows, config=config, tokens=TOKENS)


def sql(text, address=ADDRESS):
    done = subprocess.run(["psql", address, "-v", "ON_ERROR_STOP=1", "-qtA", "-c", text], capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


async def migrate(folder, row_security):
    class Job:
        left, answers = [("db.command/1", "", ["migrate"])], []

        def next(self):
            return self.left.pop(0) if self.left else None

        def done(self, code, text):
            self.answers.append((code, text))

    job = Job()
    await _loop._command(app(LINES, row_security), job, str(folder), "dev")
    return job.answers[0]


ROWS = """
insert into pr_order (id, tenant_id, note, owner) values
    (1, 'one', 'order-of-cat', 'cat'), (2, 'one', 'order-of-dog', 'dog'), (3, 'two', 'order-of-other', 'cat');
insert into pr_line (id, tenant_id, order_id) values (1, 'one', 1), (2, 'one', 2), (3, 'two', 3);
insert into pr_account (id, tenant_id, user_id, email) values
    (1, 'one', 'cat', 'cat@one.example'), (2, 'two', 'cat', 'cat@two.example');
insert into pr_invoice (id, tenant_id, user_id) values (1, 'one', 'cat'), (2, 'two', 'cat');
"""


def stored():
    """Every row, as the owner of the tables sees it."""
    return {
        "order": sql("select tenant_id, owner from pr_order order by id").splitlines(),
        "line": sql("select tenant_id, order_id from pr_line order by id").splitlines(),
        "account": sql("select tenant_id, coalesce(user_id, '-'), coalesce(email, '-') "
                       "from pr_account order by id").splitlines(),
        "invoice": sql("select tenant_id, user_id from pr_invoice order by id").splitlines(),
    }


@pytest.fixture(params=[True, False], ids=["row_security", "without"])
def made(request, tmp_path, monkeypatch):
    """A database with the rows of `ROWS`, and the app over it."""
    row_security = request.param
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    sql(f"drop database if exists {OWN} with (force)", SHARED)
    sql(f"drop role if exists {ROLE}", SHARED)
    sql(f"create role {ROLE} login", SHARED)
    sql(f"create database {OWN}", SHARED)
    code, text = asyncio.run(migrate(tmp_path, row_security))
    assert code == 0, text
    sql(f"grant select, insert, update, delete on all tables in schema public to {ROLE}; "
        f"grant usage, select on all sequences in schema public to {ROLE}; "
        f"grant execute on all functions in schema public to {ROLE}")
    sql(ROWS)
    yield app(AS_ROLE if row_security else LINES, row_security)
    sql(f"drop database if exists {OWN} with (force)", SHARED)
    sql(f"drop role if exists {ROLE}", SHARED)


async def test_an_export_shows_the_rows_of_one_tenant(serving, made):
    async with serving(made) as (client, _):
        exported = (await client.call("GET", "/person/export/cat", headers=client.bearer("ana"))).json
    found = "\n".join(exported)
    for part in ("order-of-cat", "db.pr_line ", "cat@one.example", "db.pr_invoice ", "db.v2_audit "):
        assert part in found, (part, exported)
    assert "other" not in found and "cat@two" not in found and "order-of-dog" not in found, exported


async def test_an_erase_deletes_blanks_and_keeps_in_one_tenant(serving, made):
    before = stored()
    async with serving(made) as (client, _):
        headers = client.bearer("ana")
        started = await client.call("POST", "/person/erase/cat", headers=headers)
        assert started.status == 200, started.text
        for _ in range(200):
            state = (await client.call("GET", f"/person/status/{started.json}", headers=headers)).json
            if state == "done":
                break
            await asyncio.sleep(0.1)
        assert state == "done", state
    after = stored()
    assert after["order"] == ["one|dog", "two|cat"], after
    assert after["line"] == ["one|2", "two|3"], after
    assert after["account"] == ["one|-|-", before["account"][1]], after
    assert after["invoice"] == before["invoice"], after
    names = sql("select count(*) from v2_audit where tenant = 'one' and changes::text like '%order-of-cat%'")
    assert names == "0"
    assert sql("select count(*) from v2_audit where tenant = 'two' and changes::text like '%order-of-other%'") == "1"
