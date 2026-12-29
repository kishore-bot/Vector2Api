"""A route that the engine answers without Python must give what Python would give.
Each `@db` method here is served twice: directly, and through an `async def` that
calls it. Status, type and every byte of the answer must be equal.

Needs PostgreSQL: VECTOR2_TEST_DB is the address for `psql`, and VECTOR2_TEST_DB_CONFIG
the lines of `[db]` for the same database (a second one is `[db.logs]`, same server)."""

import os
import subprocess
import uuid
from dataclasses import dataclass
from datetime import date, datetime
from decimal import Decimal

import pytest

from vector2 import App, Caller, command, query, unit
from vector2.errors import NotFound

ADDRESS = os.environ.get("VECTOR2_TEST_DB")
if not ADDRESS:
    pytest.skip("VECTOR2_TEST_DB is not set", allow_module_level=True)

from vector2.db import Model, add, db, find, get, key  # noqa: E402

LINES = os.environ["VECTOR2_TEST_DB_CONFIG"]
CONFIG = f"""[server]
http_tcp = true
[modules]
use = ["postgres"]
[db]
{LINES}
[db.logs]
{LINES}
"""
TABLE = """
drop table if exists direct_item;
create table direct_item (
    id bigserial primary key, name text not null, price numeric not null, weight double precision not null,
    code uuid not null, day date, at timestamptz not null, tenant_id text not null);
"""
TOKENS = {"a": Caller("one", "ann"), "b": Caller("two", "bob")}


class Item(Model, tenant=True, table="direct_item"):
    id: int = key()
    name: str
    price: Decimal
    weight: float
    code: uuid.UUID
    day: date | None = None
    at: datetime
    tenant_id: str


@dataclass
class NewItem:
    # First on purpose: "list" and "time" are also tags of the wire.
    name: str
    price: Decimal
    code: uuid.UUID
    at: datetime
    weight: float = 1.0
    day: date | None = None


@dataclass
class Checked(NewItem):
    """Has code of its own, so it must never be answered without Python."""

    def __post_init__(self):
        self.name = self.name.upper()


@unit(path="/items")
class Items:
    @db
    @command(path="/direct")
    def create(self, new: NewItem) -> Item:
        return add(Item(name=new.name, price=new.price, weight=new.weight, code=new.code, day=new.day, at=new.at))

    @command(path="/python")
    async def create_too(self, new: NewItem) -> Item:
        made = await self.create(new)
        return made

    @db
    @command(path="/checked")
    def create_checked(self, new: Checked) -> Item:
        return add(Item(name=new.name, price=new.price, weight=new.weight, code=new.code, day=new.day, at=new.at))

    @db
    @query(path="/direct/{id}")
    def one(self, id: int) -> Item:
        return get(Item, id)

    @query(path="/python/{id}")
    async def one_too(self, id: int) -> Item:
        found = await self.one(id)
        return found

    @db
    @query(path="/direct")
    def by_code(self, code: uuid.UUID, limit: int = 20) -> list[Item]:
        return find(Item, where=[Item.code == code], order=Item.id, limit=limit)

    @query(path="/python")
    async def by_code_too(self, code: uuid.UUID, limit: int = 20) -> list[Item]:
        found = await self.by_code(code, limit)
        return found

    @db("logs")
    @query(path="/logs/{id}")
    def in_logs(self, id: int) -> str:
        return get(Item, id).name

    @command(path="/half")
    async def half(self, new: NewItem) -> Item:
        await self.create(new)
        raise NotFound("stop after the first write")


@pytest.fixture(autouse=True)
def table():
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-q", "-c", TABLE], check=True)


def app():
    return App(Items, tokens=TOKENS, config=CONFIG)


def new(**more):
    code = str(uuid.uuid4())
    return {"name": "bolt", "price": "1.50", "code": code, "at": "2026-12-26T10:00:00+05:30", **more}


def as_ann(client):
    return client.bearer("a")


BODIES = [
    {},
    {"name": "list"},
    {"name": "time"},
    {"name": 'quote " slash \\ line \n tab \t bell \x07 é 😀'},
    {"weight": 2},
    {"weight": 0.1},
    {"weight": 1e300},
    {"price": "10.000"},
    {"day": "2024-02-29"},
    {"day": None},
    {"at": "2026-12-26T10:00:00.120000Z"},
    {"at": "1969-12-31T23:59:59.999999Z"},
    {"code": "0F8FAD5B-D9CB-469F-A165-70867728950E"},
]


@pytest.mark.parametrize("change", BODIES, ids=str)
async def test_the_same_body_gives_the_same_answer(serving, change):
    async with serving(app()) as (client, _):
        body = new(**change)
        direct = await client.call("POST", "/items/direct", body, as_ann(client))
        python = await client.call("POST", "/items/python", body, as_ann(client))
        assert (direct.status, python.status) == (200, 200), (direct.text, python.text)
        first, second = direct.json, python.json
        assert direct.body.replace(b'"id":%d' % first["id"], b"") == python.body.replace(b'"id":%d' % second["id"], b"")
        for path in (f"{first['id']}", f"?code={body['code']}", f"?code={body['code']}&limit=1"):
            path = path if path[0] == "?" else f"/{path}"
            one = await client.call("GET", f"/items/direct{path}", None, as_ann(client))
            two = await client.call("GET", f"/items/python{path}", None, as_ann(client))
            assert one.status == 200, one.text
            assert (one.status, one.body) == (two.status, two.body)
            assert one.headers["content-type"] == two.headers["content-type"]


async def test_errors_are_the_same(serving):
    async with serving(app()) as (client, _):
        one = await client.call("GET", "/items/direct/999", None, as_ann(client))
        two = await client.call("GET", "/items/python/999", None, as_ann(client))
        assert (one.status, one.body) == (two.status, two.body)
        assert one.status == 404


async def test_a_row_of_another_tenant_is_not_found(serving):
    async with serving(app()) as (client, _):
        made = await client.call("POST", "/items/direct", new(), as_ann(client))
        for way in ("direct", "python"):
            other = await client.call("GET", f"/items/{way}/{made.json['id']}", None, client.bearer("b"))
            assert other.status == 404


async def test_a_class_with_its_own_code_runs_that_code(serving):
    async with serving(app()) as (client, _):
        made = await client.call("POST", "/items/checked", new(name="nut"), as_ann(client))
        assert made.json["name"] == "NUT"


async def test_a_named_database_runs_its_own_plan(serving):
    async with serving(app()) as (client, _):
        made = await client.call("POST", "/items/direct", new(name="here"), as_ann(client))
        found = await client.call("GET", f"/items/logs/{made.json['id']}", None, as_ann(client))
        assert (found.status, found.json) == (200, "here")


async def test_a_failing_command_leaves_nothing(serving):
    async with serving(app()) as (client, _):
        body = new()
        assert (await client.call("POST", "/items/half", body, as_ann(client))).status == 404
        found = await client.call("GET", f"/items/direct?code={body['code']}", None, as_ann(client))
        assert found.json == []


async def test_the_app_can_start_twice(serving):
    same = app()
    for _ in range(2):
        async with serving(same) as (client, _server):
            assert (await client.call("GET", "/items/direct/1", None, as_ann(client))).status == 404


