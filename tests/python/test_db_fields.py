"""`fields` of the errors of a database: the names the client sent, the same with
and without Python, never a value, a table or the tenant.

SQLite needs VECTOR2_TEST_ONLY_DB (the modules are built)."""

import os
import subprocess
import sys
from typing import Annotated

import pytest

from conftest import TCP, make_tables

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

APP = '''from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Caller, Conflict, Json, command, on_error, service, unit
from vector2.db import Model, Ref, add, db, key, remove


class Team(Model, table="fields_team", tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class User(Model, table="fields_user", tenant=True, unique=[("email",), ("first_name", "last_name")]):
    id: int = key()
    tenant_id: str
    email: str
    first_name: str
    last_name: str
    team: Annotated[int, Ref(Team)]


@dataclass
class New:
    email: Annotated[str, Json("e-mail")]
    first_name: str
    last_name: str
    team: int


@unit(path="/users")
class Users:
    @db
    def put(self, new: New) -> int:
        return add(User(email=new.email, first_name=new.first_name, last_name=new.last_name, team=new.team)).id

    @db
    def team_of(self, name: str) -> int:
        return add(Team(name=name)).id

    @db
    def unteam(self, id: int) -> None:
        remove(Team, where=[Team.id == id])

    @db
    def two(self, new: New) -> int:
        add(Team(name="second"))
        return add(User(email=new.email, first_name=new.first_name, last_name=new.last_name, team=new.team)).id

    @db
    def other(self, address: str, team: int) -> int:
        return add(User(email=address, first_name=address, last_name="x", team=team)).id

    @db
    @command(path="/team/{name}")
    def made(self, name: str) -> int:
        return add(Team(name=name)).id

    # Answered without Python.
    @db
    @command(path="/straight")
    def straight(self, new: New) -> int:
        return add(User(email=new.email, first_name=new.first_name, last_name=new.last_name, team=new.team)).id

    @db
    @command(path="/straight/drop/{id}")
    def straight_drop(self, id: int) -> None:
        remove(Team, where=[Team.id == id])

    @command(path="/through")
    async def through(self, new: New) -> int:
        return await self.put(new)

    @command(path="/drop/{id}")
    async def dropped(self, id: int) -> None:
        await self.unteam(id)

    @command(path="/once", once=True)
    async def once(self, new: New) -> int:
        return await self.put(new)

    @command(path="/two")
    async def both(self, new: New) -> int:
        return await self.two(new)

    @command(path="/query/{team}")
    async def queried(self, team: int, email: str) -> int:
        return await self.other(email, team)

    @command(path="/twice/{email}")
    async def twice(self, email: str, new: New) -> int:
        return await self.put(new)

    @command(path="/address/{address}/{team}")
    async def address(self, address: str, team: int) -> int:
        return await self.other(address, team)


@service
class Words:
    @on_error(Conflict)
    def conflict(self, error: Conflict) -> Conflict:
        seen = ",".join(f"{one.place}.{one.field}:{one.rule}" for one in error.fields)
        return Conflict(f"worded {seen}", fields=error.fields)


TOKENS = {"ann": Caller("acme-tenant", "ann")}
'''

SECRET = "do-not-repeat-4711"


def config(folder, server=""):
    return (f'{TCP}{server}[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\n'
            f'name = "{folder.as_posix()}/fields_test.db"\n')


@pytest.fixture
def made(tmp_path, monkeypatch):
    (tmp_path / "fields_app.py").write_text(APP, encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    sys.modules.pop("fields_app", None)
    import fields_app

    def app(server="", **options):
        return fields_app.App(fields_app.Users, config=config(tmp_path, server), json_names="camel",
                              tokens=fields_app.TOKENS, **options)

    return fields_app, app, tmp_path


def new(email="a@b", first="Ann", last="Lee", team=1):
    return {"e-mail": email, "firstName": first, "lastName": last, "team": team}


def entries(reply):
    assert SECRET not in reply.text and "fields_" not in reply.text and "acme" not in reply.text, reply.text
    error = reply.json.get("error", reply.json)
    return reply.status, [(one["in"], one["field"], one["rule"]) for one in error.get("fields", [])]


async def test_the_fields_of_a_database_error(made, serving):
    module, app, folder = made
    done = app()
    await make_tables(done, folder)
    async with serving(done) as (client, _):
        ann = client.bearer("ann")

        async def post(path, body=None, **headers):
            return await client.call("POST", f"/users{path}", body, {**ann, **headers})

        assert (await post("/team/first")).json == 1
        assert (await post("/through", new(SECRET))).status == 200
        taken = [("body", "e-mail", "unique")]
        replies = [await post(path, new(SECRET, "Bo")) for path in ("/straight", "/through", "/two")]
        replies.append(await post("/once", new(SECRET, "Bo"), **{"idempotency-key": "k-1"}))
        for reply in replies:
            assert entries(reply) == (409, taken), reply.text
            assert reply.text == replies[0].text
        # A rule over two fields has one entry for each, and none for the tenant.
        both = [("body", "firstName", "unique"), ("body", "lastName", "unique")]
        for path in ("/straight", "/through"):
            reply = await post(path, new("c@d"))
            assert entries(reply) == (409, both), reply.text
            assert reply.json["error"]["message"] == "first_name, last_name is taken", reply.text
            reply = await post(path, new("e@f", "Eve", team=999999))
            assert entries(reply) == (404, [("body", "team", "not_found")]), reply.text
        # The row is still used: the input that named it.
        used = [("path", "id", "in_use")]
        for path in ("/straight/drop/1", "/drop/1"):
            reply = await post(path)
            assert entries(reply) == (409, used), reply.text
        reply = await post(f"/query/1?email={SECRET}")
        assert entries(reply) == (409, [("query", "email", "unique")]), reply.text
        # Two inputs with one name: neither is marked.
        reply = await post("/twice/x", new(SECRET, "Bo"))
        assert entries(reply) == (409, []), reply.text
        # The column is no input of this route: the message alone.
        reply = await post(f"/address/{SECRET}/1")
        assert entries(reply) == (409, []), reply.text
        assert reply.json["error"]["message"] == "email is taken", reply.text


async def test_problem_details_and_on_error(made, serving):
    module, app, folder = made
    done = app('errors = "problem"\n', provide=[module.Words])
    await make_tables(done, folder)
    async with serving(done) as (client, _):
        ann = client.bearer("ann")
        assert (await client.call("POST", "/users/team/first", None, ann)).status == 200
        assert (await client.call("POST", "/users/through", new(), ann)).status == 200
        reply = await client.call("POST", "/users/through", new(first="Bo"), ann)
        assert entries(reply) == (409, [("body", "e-mail", "unique")]), reply.text
        assert reply.json["detail"] == "worded body.e-mail:unique", reply.text


async def test_a_rule_of_the_table(made, serving):
    module, app, folder = made
    done = app()
    await make_tables(done, folder)
    # A rule made by hand, in a process of its own: two SQLite libraries in one
    # process break each other's locks.
    change = ("import sqlite3, sys\n"
              "base = sqlite3.connect(sys.argv[1])\n"
              "text = base.execute(\"select sql from sqlite_master where name='fields_team'\").fetchone()[0]\n"
              "base.execute('drop table fields_team')\n"
              "base.execute(text.rstrip()[:-1] + ', constraint fields_team_name_check check (length(name) < 5))')\n"
              "base.commit()\n")
    subprocess.run([sys.executable, "-c", change, folder / "fields_test.db"], check=True)
    async with serving(done) as (client, _):
        reply = await client.call("POST", "/users/team/too-long", None, client.bearer("ann"))
        assert entries(reply) == (422, [("path", "name", "check")]), reply.text
