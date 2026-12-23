"""Declared writes: `.create()`, `.update()` and `.delete()` in a unit run in
Rust, without Python. Each answer is compared with the one of a `@command`
that does the same with `db.add`, `db.update` and `db.delete`."""

import dataclasses
import json
from dataclasses import dataclass
from datetime import datetime
from typing import Annotated, Literal
from uuid import UUID

import pytest
from conftest import Reply

from vector2 import (
    App, Caller, Db, Deleted, MaxLen, Model, Range, Ref, StartupError, Unique, after, cached, command, key, now,
    query, unit, version,
)
from vector2.api.docs import render
from vector2.api.openapi import openapi
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.data.row import plan_row
from vector2.data.tenant import unscoped

TOKENS = {"blue": Caller("blue", permissions=("items.write",)), "green": Caller("green", permissions=("items.write",)),
          "reader": Caller("blue")}


class Kind(Model, table="w_kinds"):
    """Global: a reference to it is checked by the database."""

    id: int = key()
    name: str


class Shop(Model, tenant=True, table="w_shops"):
    id: int = key()
    tenant_id: str
    name: Annotated[str, MaxLen(40)]


class Item(Model, tenant=True, table="w_items"):
    id: int = key()
    tenant_id: str
    number: Annotated[str, MaxLen(20), Unique()]
    shop_id: Annotated[int | None, Ref(Shop)] = None
    kind_id: Annotated[int | None, Ref(Kind)] = None
    qty: Annotated[int, Range(0, 100)] = 1
    state: Literal["open", "done"] = "open"
    version: int = version()
    created: datetime = now()
    deleted_at: Deleted = None


class Tag(Model, table="w_tags"):
    """A str key, which the client gives."""

    code: Annotated[str, MaxLen(20)] = key()
    title: str


class Label(Model, table="w_labels"):
    id: UUID = key()
    tag: Annotated[str, Ref(Tag)]


@dataclass
class NewItem:
    number: Annotated[str, MaxLen(20)]
    shop_id: int | None = None
    kind_id: int | None = None
    qty: Annotated[int, Range(0, 100)] = 1
    state: Literal["open", "done"] = "open"


@dataclass
class ItemChange:
    version: int
    number: Annotated[str, MaxLen(20)] | None = None
    shop_id: int | None = None
    qty: Annotated[int, Range(0, 100)] | None = None


@dataclass
class NewTag:
    code: Annotated[str, MaxLen(20)]
    title: str


WRITE = dict(allow="items.write")
FIELDS = (Item.number, Item.shop_id, Item.kind_id, Item.qty, Item.state)


@unit
class Items:
    db: Db

    one = query(Item).get()
    create = query(Item, **WRITE).create(*FIELDS)
    change = query(Item, **WRITE).update(Item.number, Item.shop_id, Item.qty)
    remove = query(Item, **WRITE).delete()

    @command(path="/py", **WRITE)
    async def py_create(self, item: NewItem) -> Item:
        return await self.db.add(Item.of(item))

    @command(method="PATCH", path="/py/{id}", **WRITE)
    async def py_change(self, id: int, change: ItemChange) -> Item:
        row = await self.db.get(Item, id)
        changes = {name: value for name, value in vars(change).items() if name != "version" and value is not None}
        return await self.db.update(dataclasses.replace(row, version=change.version), **changes)

    @command(method="DELETE", path="/py/{id}", **WRITE)
    async def py_remove(self, id: int, version: int) -> None:
        row = await self.db.get(Item, id)
        await self.db.delete(dataclasses.replace(row, version=version))


@unit
class Shops:
    db: Db

    create = query(Shop).create(Shop.name)
    remove = query(Shop).delete()

    @command(method="DELETE", path="/py/{id}")
    async def py_remove(self, id: int) -> None:
        await self.db.delete(await self.db.get(Shop, id))

    @query
    async def cached(self) -> list[Shop]:
        return await self.db.all(query(Shop).newest(), cache="30s")


@unit
class Tags:
    db: Db

    create = query(Tag, public=True).create(Tag.code, Tag.title)
    label = query(Label, public=True, path="/labels").create(Label.tag)
    drop = query(Tag, public=True).delete()

    @command(path="/py", public=True)
    async def py_create(self, tag: NewTag) -> Tag:
        return await self.db.add(Tag.of(tag))


async def send(tls, port, method, path, body=None, token=None) -> Reply:
    options = ["-X", method, "-w", "\n%{http_code}"]
    if body is not None:
        text = body if isinstance(body, str) else json.dumps(body)
        options += ["-H", "content-type: application/json", "--data-binary", text]
    process = await tls.start(port, path, *options, token=token)
    out, _ = await process.communicate()
    text, _, status = out.decode().rpartition("\n")
    return Reply(int(status), text)


def same(native: Reply, python: Reply, *drop: str) -> None:
    """The same status and body, but for fields of a new row such as its key."""
    assert native.status == python.status, (native, python)
    if native.status == 200 and drop:
        mine, theirs = native.json, python.json
        for name in drop:
            mine.pop(name), theirs.pop(name)
        assert mine == theirs
    else:
        assert native.body == python.body


async def fill(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Kind, Shop, Item, Tag, Label)
        await db.add(Kind(name="box"))
        with unscoped():
            await db.add(Shop(tenant_id="blue", name="blue shop"))
            await db.add(Shop(tenant_id="green", name="green shop"))


async def test_writes_answer_as_python_does(database, tls) -> None:
    await fill(database)
    app = App(Items, Shops, Tags, config={"database": database}, tokens=TOKENS)
    async with app.serve(**tls.files) as server:
        port = server.port

        async def create(body, token="blue", drop=("id", "created", "number")):
            native = await send(tls, port, "POST", "/items", body, token)
            python = await send(tls, port, "POST", "/items/py", body | {"number": body["number"] + "p"}
                                if isinstance(body, dict) and "number" in body else body, token)
            same(native, python, *drop)
            return native

        made = await create({"number": "a1", "shop_id": 1, "kind_id": 1})
        assert made.json | {"created": None} == {
            "id": 1, "tenant_id": "blue", "number": "a1", "shop_id": 1, "kind_id": 1, "qty": 1, "state": "open",
            "version": 1, "created": None, "deleted_at": None}
        # Taken already, in this tenant. Another tenant may have it.
        taken = await send(tls, port, "POST", "/items", {"number": "a1"}, "blue")
        python = await send(tls, port, "POST", "/items/py", {"number": "a1"}, "blue")
        same(taken, python)
        assert (taken.status, taken.json["error"]) == (
            409, {"code": "E_CONFLICT", "message": "this number is already taken"})
        green = await send(tls, port, "POST", "/items", {"number": "a1"}, "green")
        assert green.status == 200
        # A shop of another tenant is not there (404), a kind that is not there breaks a rule (400).
        other = await create({"number": "b1", "shop_id": 2})
        assert (other.status, other.json["error"]["message"]) == (404, "there is no such Shop")
        bad = await create({"number": "b2", "kind_id": 99})
        assert (bad.status, bad.json["error"]) == (
            400, {"code": "E_VALIDATION", "message": "kind_id: there is no such Kind"})
        # The tenant comes from the caller, never from the body.
        for body in ({"number": "c1", "tenant_id": "green"}, {"number": "c2", "qty": 101}, {"qty": 1},
                     {"number": "x" * 21}, {"number": "c3", "state": "lost"}, "[1]", "{", {"number": "a\u0000b"}):
            await create(body)
        assert (await send(tls, port, "POST", "/items", {"number": "d1"}, None)).status == 401
        assert (await send(tls, port, "POST", "/items", {"number": "d1"}, "reader")).status == 403

        async def change(key, body, token="blue"):
            native = await send(tls, port, "PATCH", f"/items/{key}", body, token)
            python = await send(tls, port, "PATCH", f"/items/py/{key}", body, token)
            return native, python

        native, _ = await change(1, {"version": 1, "qty": 5})
        assert (native.status, native.json["qty"], native.json["version"], native.json["number"]) == (200, 5, 2, "a1")
        # Now version 2 is current: both see the old one as stale.
        native, python = await change(1, {"version": 1, "qty": 6})
        same(native, python)
        assert (native.status, native.json["error"]) == (409, {
            "code": "E_CONFLICT", "message": "this Item was changed by somebody else since it was read. Read it again"})
        # Another tenant's row is not there, stale or not.
        for version_sent in (1, 2):
            native, python = await change(1, {"version": version_sent, "qty": 7}, "green")
            same(native, python)
            assert native.status == 404
        native, python = await change(1, {"version": 2, "shop_id": 2})
        same(native, python)
        assert native.status == 404
        native, python = await change(1, {"version": 2, "number": "a1p"})
        same(native, python)
        assert (native.status, native.json["error"]["message"]) == (409, "this number is already taken")
        # A field that is left out stays, null sets NULL, and the version alone changes nothing.
        native, _ = await change(1, {"version": 2, "shop_id": None})
        assert (native.status, native.json["shop_id"], native.json["kind_id"], native.json["qty"]) == (200, None, 1, 5)
        nothing, _ = await change(1, {"version": 3})
        assert (nothing.status, nothing.json["error"]["message"]) == (400, "say what to change: send at least one field")
        assert (await change(1, {"qty": 1}))[0].status == 400  # no version
        assert (await change(1, {"version": 3, "number": None}))[0].status == 400

        # Delete: a soft delete, with the version as ?version=.
        assert (await send(tls, port, "DELETE", "/items/1", token="blue")).status == 400
        for path in ("/items/1?version=1", "/items/py/1?version=1"):
            stale = await send(tls, port, "DELETE", path, token="blue")
            assert (stale.status, stale.json["error"]["code"]) == (409, "E_CONFLICT")
        gone = await send(tls, port, "DELETE", "/items/1?version=3", token="blue")
        assert (gone.status, gone.body) == (200, "null")
        removed = await send(tls, port, "DELETE", f"/items/py/{green.json['id']}?version=1", token="green")
        assert (removed.status, removed.body) == (200, "null")
        # A soft-deleted row is gone for get, update and delete.
        assert (await send(tls, port, "GET", "/items/1", token="blue")).status == 404
        same(*(await change(1, {"version": 4, "qty": 1})))
        for path in ("/items/1?version=4", "/items/py/1?version=4"):
            assert (await send(tls, port, "DELETE", path, token="blue")).status == 404
        async with open_db(Config({"database": database}).database) as db:
            rows, _ = await db._run('SELECT "version", "deleted_at" IS NOT NULL AS gone FROM "w_items" WHERE "id" = 1', [])
            assert rows == [{"version": 4, "gone": True}]

        # A hard delete of a shop that an item still needs.
        await send(tls, port, "POST", "/items", {"number": "e1", "shop_id": 1}, "blue")
        native = await send(tls, port, "DELETE", "/shops/1", token="blue")
        python = await send(tls, port, "DELETE", "/shops/py/1", token="blue")
        same(native, python)
        assert (native.status, native.json["error"]["message"]) == (409, "this Shop is still in use")

        # The cache of a Python read is cleared after a write in Rust.
        before = await send(tls, port, "GET", "/shops/cached", token="blue")
        assert [shop["name"] for shop in before.json] == ["blue shop"]
        made = await send(tls, port, "POST", "/shops", {"name": "new"}, "blue")
        assert made.status == 200
        for _ in range(50):
            after_write = await send(tls, port, "GET", "/shops/cached", token="blue")
            if len(after_write.json) == 2:
                break
        assert [shop["name"] for shop in after_write.json] == ["new", "blue shop"]
        assert (await send(tls, port, "DELETE", f"/shops/{made.json['id']}", token="blue")).body == "null"
        assert (await send(tls, port, "DELETE", "/shops/2", token="blue")).status == 404

        # A str key from the client, and a UUID made from the time.
        native = await send(tls, port, "POST", "/tags", {"code": "t1", "title": "one"})
        assert (native.status, native.json) == (200, {"code": "t1", "title": "one"})
        native = await send(tls, port, "POST", "/tags", {"code": "t1", "title": "two"})
        python = await send(tls, port, "POST", "/tags/py", {"code": "t1", "title": "two"})
        same(native, python)
        assert native.json["error"]["message"] == "this Tag exists already"
        labels = [await send(tls, port, "POST", "/tags/labels", {"tag": "t1"}) for _ in range(3)]
        keys = [UUID(label.json["id"]) for label in labels]
        assert all(key.version == 7 for key in keys) and keys == sorted(keys)
        assert (await send(tls, port, "POST", "/tags/labels", {"tag": "t9"})).json["error"]["message"] == (
            "tag: there is no such Tag")
        assert (await send(tls, port, "DELETE", "/tags/t1")).json["error"]["message"] == "this Tag is still in use"


def test_the_statements() -> None:
    created = plan_row(query(Item).create(Item.number, Item.qty), "here", False)
    assert created.statement == (
        'INSERT INTO "w_items" ("tenant_id", "number", "qty", "state") VALUES ($1, $2, $3, $4) RETURNING '
        '"id", "tenant_id", "number", "shop_id", "kind_id", "qty", "state", "version", "created", "deleted_at"'
    )
    assert created.params == [("tenant",), ("field", 0), ("field", 1), ("fixed", "open")]
    assert created.defaults == (None, 1) and [f.required for f in created.body.fields] == [True, False]
    changed = plan_row(query(Item).update(Item.qty).only(Item.id, Item.qty), "here", False)
    assert changed.statement == (
        'UPDATE "w_items" SET "qty" = CASE WHEN $1 THEN $2 ELSE "qty" END, "version" = "version" + 1 '
        'WHERE "id" = $3 AND "tenant_id" = $4 AND "deleted_at" IS NULL AND "version" = $5 RETURNING "id", "qty"'
    )
    assert changed.exists == 'SELECT 1 FROM "w_items" WHERE "id" = $1 AND "tenant_id" = $2 AND "deleted_at" IS NULL'
    assert changed.version_at == 1
    removed = plan_row(query(Item).delete(), "here", False)
    assert removed.statement == (
        'UPDATE "w_items" SET "deleted_at" = now(), "version" = "version" + 1 '
        'WHERE "id" = $1 AND "tenant_id" = $2 AND "deleted_at" IS NULL AND "version" = $3'
    )
    assert removed.params[-1] == ("query", 0) and removed.shown == []
    hard = plan_row(query(Tag).delete(), "here", True)
    assert (hard.statement, hard.exists) == ('DELETE FROM "w_tags" WHERE "code" = $1', None)
    label = plan_row(query(Label).create(Label.tag), "here", True)
    assert label.params == [("uuid",), ("field", 0)]


class Odd(Model, tenant=True, table="w_odds"):
    id: int = key()
    tenant_id: str
    name: str
    tags: list[str] = dataclasses.field(default_factory=list)
    when: datetime = dataclasses.field(default_factory=datetime.now)


def test_wrong_writes() -> None:
    def refused(select, message, public=False):
        with pytest.raises(StartupError, match=message):
            plan_row(select, "Items.x", public)

    refused(query(Item).create(Item.number, Item.tenant_id), "is the tenant, which the server fills")
    refused(query(Item).create(Item.number, Item.version), "filled by the engine")
    refused(query(Item).create(Item.number, Item.created), "filled by the engine")
    refused(query(Item).create(Item.number, Item.deleted_at), "filled by the engine")
    refused(query(Item).create(Item.number, Item.id), "is the key, which a client cannot choose")
    refused(query(Item).update(Item.id), "is the key, which a client cannot change")
    refused(query(Item).create(Item.qty), "Item.number has no default, so list it")
    refused(query(Item).create(), "name the fields that a client may send")
    refused(query(Item).create(Item.number, Item.number), "names a field twice")
    refused(query(Item).where(Item.state == "open").create(Item.number), "a new row fits no condition")
    refused(query(Item).where(Item.state == "open").update(Item.state), "is in .where")
    refused(query(Item).create(Item.number), "a tenant route needs a caller", public=True)
    refused(query(Item, replica=True).update(Item.qty), "reads the primary")
    refused(query(Item).only(Item.id).delete(), "a delete answers null")
    refused(query(Tag).create(Tag.title), "the key Tag.code is a str")
    refused(query(Odd).create(Odd.name), "has a default_factory")
    refused(query(Odd).create(Odd.name, Odd.tags, Odd.when), "stored as JSON")
    with pytest.raises(TypeError, match="one route"):
        query(Item).delete().update(Item.qty)

    class Checked(Model, table="w_checked"):
        id: int = key()
        name: str

        def __post_init__(self) -> None:
            if not self.name:
                raise ValueError("a name")

    # `db.add` runs the check, a write in Rust would not.
    refused(query(Checked).create(Checked.name), "Checked has __post_init__, which a declared write")
    refused(query(Checked).update(Checked.name), "Checked has __post_init__, which a declared write")
    assert plan_row(query(Checked).get(), "Items.x", True).kind == "get"
    assert plan_row(query(Checked).delete(), "Items.x", True).kind == "delete"


@pytest.mark.parametrize(
    ("members", "message"),
    [
        ({"x": query(Shop, path="/{id}").create(Shop.name)}, "a new row has no key yet"),
        ({"x": query(Shop, path="/x").delete()}, "has {id}, the key, and no other"),
    ],
)
def test_wrong_write_routes(members, message) -> None:
    Bad = unit(type("Bad", (), members))
    with pytest.raises(StartupError, match=message):
        App(Bad, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)


def test_writes_fail_closed() -> None:
    """What a write in Rust cannot do is refused at startup, never left out."""

    class Cached:
        create = query(Shop).create(Shop.name)

        @cached(ttl=30)
        async def names(self) -> list[str]:
            return []

    with pytest.raises(StartupError, match="@cached methods, which a write without Python would not clear"):
        App(unit(Cached), config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)

    async def audit(call, outcome) -> None:
        pass

    class Audited:
        create = query(Shop).create(Shop.name)

    with pytest.raises(StartupError, match="is a native route, which runs without Python, so middleware"):
        App(unit(after(audit)(Audited)), config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)


def test_docs() -> None:
    app = App(Items, Shops, Tags, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)
    docs = render(app)
    assert "`PATCH /items/{id}`" in docs and "`POST /items`" in docs and "`DELETE /items/{id}`" in docs
    spec = openapi(app)
    assert "/items/{id}" in spec["paths"] and "patch" in spec["paths"]["/items/{id}"]
