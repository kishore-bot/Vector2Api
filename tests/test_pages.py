"""Pages: queries that the engine serves as routes, without Python."""

import asyncio
import logging
from typing import Annotated, Literal

import pytest
from test_models import Everything, everything

from vector2 import App, Caller, Db, MaxLen, Model, StartupError, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.data.page import plan_page

TOKENS = {"blue": Caller("blue"), "green": Caller("green"), "blue-2": Caller("blue")}


class Item(Model):
    id: int = key()
    tenant: str
    name: Annotated[str, MaxLen(40)]
    state: Literal["open", "done"] = "open"
    note: str | None = None


class Slow(Model, table="slow_items"):
    id: int = key()
    tenant: str


class Odd(Model, table="odd_items"):
    """A view whose rows break the rules of the fields."""

    id: int = key()
    tenant: str
    state: Literal["open", "done"]
    name: str


class Named(Model):
    id: int = key()
    cursor: str


def mine(model=Item, **route):
    return query(model, **route).where(model.tenant == Caller.tenant)


@unit
class Items:
    db: Db

    recent = mine(path="/").newest().filter(Item.state).only(Item.id, Item.name, Item.state).page(2, most=3)
    by_name = mine().order(Item.name, Item.id.desc()).filter(Item.note).page(2)
    everything = query(Everything, public=True).newest().page(10)
    slow = mine(Slow).page(5)
    odd = mine(Odd).filter(Odd.id).page(5)
    _open = mine().where(Item.state == "open")

    @query(public=True)
    async def all_everything(self) -> list[Everything]:
        return await self.db.all(query(Everything).newest())


def statements(select) -> list[str]:
    return plan_page(select, "here", False).statements


def test_the_statements() -> None:
    found = statements(mine().newest().filter(Item.state).page(20))
    head = 'SELECT "id", "tenant", "name", "state", "note" FROM "items" WHERE "tenant" = $1'
    assert found == [
        f'{head} ORDER BY "id" DESC LIMIT $2',
        f'{head} AND "state" = $2 ORDER BY "id" DESC LIMIT $3',
        f'{head} AND "id" < $2 ORDER BY "id" DESC LIMIT $3',
        f'{head} AND "state" = $2 AND "id" < $3 ORDER BY "id" DESC LIMIT $4',
    ]
    # The key goes last, the way of the sort before it.
    one_way = statements(query(Item).order(Item.name.desc()).only(Item.id).page(5))
    assert one_way[1] == (
        'SELECT "id", "name" FROM "items" WHERE ("name", "id") < ($1, $2) '
        'ORDER BY "name" DESC, "id" DESC LIMIT $3'
    )
    mixed = statements(query(Item).order(Item.name, Item.id.desc()).page(5))
    assert 'WHERE (("name" > $1) OR ("name" = $1 AND "id" < $2)) ORDER BY "name", "id" DESC' in mixed[1]
    plan = plan_page(mine().where(Item.state == "open").page(3), "here", False)
    assert (plan.values, plan.tenant_at, plan.size) == ([None, "open"], [0], 3)


def test_wrong_pages() -> None:
    def refused(select, message, public=False):
        with pytest.raises(StartupError, match=message):
            plan_page(select, "Items.x", public)

    refused(query(Item).order(Item.note).page(5), "sorted by Item.note, which can be None")
    refused(mine().page(5), "public route has no caller", public=True)
    refused(query(Item).where(Item.tenant != Caller.tenant).page(5), "with == and a str")
    refused(query(Item).where(Item.id == Caller.tenant).page(5), "with == and a str")
    refused(query(Item).order(Item.note.desc(), Item.name).page(5), "can be None")
    refused(query(Item).filter(Item.state, Item.state).page(5), "a filter twice")
    refused(query(Everything).order(Everything.sizes).page(5), "stored as JSON")
    refused(query(Everything).filter(Everything.tags).page(5), "stored as JSON")
    refused(query(Item).only(Item.id, Item.id).page(5), "shows a field twice")
    refused(query(Named).filter(Named.cursor).page(5), "cannot be called cursor, a page uses that name")
    with pytest.raises(StartupError, match="cursor can hold"):
        plan_page(query(Everything).order(Everything.text).page(5), "x", False)
    with pytest.raises(TypeError, match="a page has no limit"):
        query(Item).limit(5).page(5)
    with pytest.raises(TypeError, match="a page has no limit"):
        query(Item).page(5).limit(5)
    with pytest.raises(ValueError, match="less than the page size"):
        query(Item).page(5, most=4)
    with pytest.raises(ValueError, match="a page size is from 1"):
        query(Item).page(0)


@pytest.mark.parametrize(
    ("member", "message"),
    [
        (query(Item).newest(), r"Bad.x is a query without .page\(\), so it would have no limit"),
        (query(Item, path="/{id}").page(2), "a page has no"),
        (query(Item).filter(Item.id).page(2).filter(Item.name, Item.state, Item.note, Item.tenant, Item.id), "filter twice|more than 6"),
    ],
)
def test_wrong_page_routes(member, message) -> None:
    Bad = unit(type("Bad", (), {"x": member}))
    with pytest.raises(StartupError, match=message):
        App(Bad, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)


@unit
class OnlyPages:
    recent = mine().page(2)


def test_a_page_needs_the_real_database() -> None:
    with pytest.raises(StartupError, match=r"OnlyPages.recent needs Db, so vector.toml needs \[database\]"):
        App(OnlyPages, config={}, tokens=TOKENS)

    class Fake(Db):
        def __init__(self) -> None:
            pass

    app = App(OnlyPages, provide=[Fake()], config={}, tokens=TOKENS)
    with pytest.raises(StartupError, match="need the real database of \\[database\\], not Fake"):
        app._pages_database()


async def test_pages_in_code_are_refused(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        with pytest.raises(TypeError, match="is a route"):
            await db.all(Items.recent)
        with pytest.raises(TypeError, match="Caller.tenant works only in a page"):
            await db.all(Items._open)


def test_docs_and_explain() -> None:
    app = App(Items, config={"database": {"name": "a", "user": "b"}}, tokens=TOKENS)
    text = explain(app)
    assert "/items  " in text and "query: limit?, cursor?, state?  native" in text
    docs = render(app)
    assert "`GET /items`" in docs and "| `cursor` | query | text, 1 to 1024 characters | no |" in docs
    assert "| `limit` | query | int, 1 to 3 | no, default `2` |" in docs
    # A filter is a value, never null: then it is left out.
    assert "| `state` | query | one of `open`, `done` | no |" in docs
    (note,) = [line for line in docs.splitlines() if line.startswith("| `note` | query |")]
    assert "text" in note and "null" not in note
    assert "a page: `rows`, a list of objects with `id` (int), `name` (text), `state`" in docs
    assert "next_cursor" in docs and "Runs in the engine, without Python." in docs


async def fill(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Item, Everything, Slow)
        for i in range(7):
            for tenant in ("blue", "green"):
                state = "done" if i % 3 == 0 else "open"
                await db.add(Item(tenant=tenant, name=f"{tenant} {i % 4}", state=state))
        for i in range(3):
            await db.add(everything(number=i, maybe=None if i else 5, size=None if i == 1 else everything().size))
        # Stored before `unit` had a default: both lanes fill it in.
        await db._run('UPDATE "Everything" SET size = \'{"width": 5}\'::jsonb WHERE number = 0', [])
        await db._run("DROP TABLE slow_items", [])
        await db._run("CREATE VIEW slow_items AS SELECT 1::bigint AS id, 'blue' AS tenant FROM pg_sleep(30)", [])
        await db._run(
            "CREATE VIEW odd_items AS SELECT * FROM (VALUES (1::bigint, 'blue', 'open', 'fine'), "
            "(2, 'blue', 'lost', 'a'), (3, 'blue', 'open', NULL)) AS t (id, tenant, state, name)",
            [],
        )


async def walk(tls, port, path, token, limit=None) -> list[dict]:
    """Every row, page by page."""
    rows, cursor = [], None
    for _ in range(20):
        query_string = "&".join(
            part
            for part in (f"limit={limit}" if limit else "", f"cursor={cursor}" if cursor else "")
            if part
        )
        if query_string:
            query_string = ("&" if "?" in path else "?") + query_string
        reply = await tls.get(port, path + query_string, token=token)
        assert reply.status == 200, reply.body
        rows += reply.json["rows"]
        cursor = reply.json["next_cursor"]
        if cursor is None:
            return rows
    raise AssertionError("no end")


async def test_pages_over_http3(database, tls, caplog) -> None:
    await fill(database)
    app = App(Items, config={"database": database}, tokens=TOKENS)
    async with app.serve(**tls.files) as server:
        port = server.port

        first = await tls.get(port, "/items", token="blue")
        assert first.status == 200
        assert first.json["rows"] == [
            {"id": 13, "name": "blue 2", "state": "done"},
            {"id": 11, "name": "blue 1", "state": "open"},
        ]
        assert first.body.startswith('{"rows":[{"id":13,"name":"blue 2","state":"done"},')
        # Only the caller's tenant, whatever the token, page after page.
        for token, tenant in (("blue", "blue"), ("blue-2", "blue"), ("green", "green")):
            for limit in (None, 1, 3):
                rows = await walk(tls, port, "/items", token, limit)
                assert [row["name"].split()[0] for row in rows] == [tenant] * 7
                assert [row["id"] for row in rows] == sorted((r["id"] for r in rows), reverse=True)
        done = await walk(tls, port, "/items?state=done", "green")
        assert [row["id"] for row in done] == [14, 8, 2]
        # Equal names: the key decides, here largest first.
        by_name = await walk(tls, port, "/items/by-name", "blue")
        assert [(row["name"], row["id"]) for row in by_name] == [
            ("blue 0", 9), ("blue 0", 1), ("blue 1", 11), ("blue 1", 3),
            ("blue 2", 13), ("blue 2", 5), ("blue 3", 7),
        ]
        assert set(by_name[0]) == {"id", "tenant", "name", "state", "note"}

        # The same bytes as the Python lane.
        native = await tls.get(port, "/items/everything")
        python = await tls.get(port, "/items/all-everything")
        assert native.body == '{"rows":' + python.body + ',"next_cursor":null}'
        assert native.body.count('"size":{"width":5,"unit":"mm"}') == 2

        for path, field in [
            ("/items?limit=4", "limit"),
            ("/items?limit=0", "limit"),
            ("/items?cursor=MToz!", "cursor"),
            ("/items?cursor=", "cursor"),
            ("/items?cursor=Mjox", "cursor"),
            ("/items?state=lost", "state"),
            ("/items?tenant=green", "tenant"),
        ]:
            reply = await tls.get(port, path, token="blue")
            assert (reply.status, reply.json["error"]["fields"][0]["field"]) == (400, field), path
        # A cursor of another list fits only if its values do.
        other = (await tls.get(port, "/items/by-name?limit=1", token="blue")).json["next_cursor"]
        assert (await tls.get(port, f"/items?cursor={other}", token="blue")).status == 400
        assert (await tls.get(port, "/items")).status == 401

        # Rows that break the rules of their fields are a 500, as in Python.
        assert (await tls.get(port, "/items/odd?id=1", token="blue")).json["rows"][0]["name"] == "fine"
        for row in (2, 3):
            reply = await tls.get(port, f"/items/odd?id={row}", token="blue")
            assert (reply.status, reply.error) == (500, "E_INTERNAL"), row

        # A client that leaves stops the query on the server.
        process = await tls.start(port, "/items/slow", "--max-time", "1", token="blue")
        await process.communicate()
        async with open_db(Config({"database": database}).database) as db:

            async def sleeping() -> int:
                sql = "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE query LIKE '%slow_items%' AND state = 'active' AND pid <> pg_backend_pid()"
                rows, _ = await db._run(sql, [])
                return rows[0]["n"]

            # Well before the statement timeout of 5 seconds.
            for _ in range(40):
                if not await sleeping():
                    break
                await asyncio.sleep(0.05)
            assert await sleeping() == 0

            # A failure is a 500 for the client, and the reason is in the log.
            await db._run("DROP VIEW slow_items", [])
        with caplog.at_level(logging.ERROR, "vector2"):
            broken = await tls.get(port, "/items/slow", token="blue")
            assert (broken.status, broken.error) == (500, "E_INTERNAL")
            assert "slow_items" not in broken.body
            for _ in range(100):
                if "Items.slow failed" in caplog.text:
                    break
                await asyncio.sleep(0.02)
            assert "Items.slow failed" in caplog.text and 'relation "slow_items" does not exist' in caplog.text
