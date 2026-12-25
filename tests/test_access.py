"""Roles (RBAC) and rules (ABAC) as classes. Every mistake must stop the app, and
every way around a rule must be closed."""

import asyncio
import contextlib
import sys
import types
from collections.abc import AsyncIterator
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated

import pytest
from vector2 import (
    SIGNED_IN,
    Access,
    AccessCan,
    App,
    Caller,
    Can,
    Cors,
    Count,
    Db,
    Inject,
    Model,
    Rate,
    Ref,
    Reply,
    Request,
    Role,
    StartupError,
    StoredRoles,
    cached,
    command,
    key,
    provider,
    query,
    raw,
    rule,
    stream,
    unit,
)
from vector2.config.settings import Config
from vector2.data import tenant
from vector2.data.db import open_db
from vector2.testing import TestApp


class BillCan(Can):
    READ = "bills:read"
    WRITE = "bills:write"
    REFUND = "bills:refund"
    MINE = "bills:mine"
    BROKEN = "bills:broken"
    QUIET = "bills:quiet"


class Viewer(Role):
    can = BillCan.READ, BillCan.MINE


class Staff(Viewer):
    can = BillCan.WRITE


class Boss(Staff):
    can = BillCan.REFUND, BillCan.BROKEN, BillCan.QUIET


class Bill(Model, table="access_bills", tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    total: int


class Line(Model, table="access_lines", tenant=True):
    id: int = key()
    tenant_id: str
    bill_id: Annotated[int, Ref(Bill)]


@dataclass
class BillView:
    id: int
    owner: str
    lines: Annotated[int, Count(Line.bill_id)]


@dataclass
class Refund:
    amount: int


@provider
class Limit:
    most = 500


@rule(BillCan.REFUND)
class RefundRule:
    limit: Limit

    async def allow(self, user: Caller, bill: Bill, body: Refund) -> bool:
        await asyncio.sleep(0.02)  # time for another refund to come in between
        return body.amount <= min(bill.total, self.limit.most)


@rule(BillCan.MINE)
class OwnBills:
    def only(self, user: Caller):
        if user.user_id == "nobody":
            return False
        return True if user.can(BillCan.REFUND) else Bill.owner == user.user_id


@rule(BillCan.BROKEN)
class Broken:
    def allow(self, user: Caller) -> bool:
        raise RuntimeError("a mistake in the rule")


@rule(BillCan.QUIET)
class Quiet:
    def allow(self, user: Caller) -> bool:
        """Somebody forgot the return."""


@provider
def access() -> Access:
    return Access(roles=[Viewer, Staff, Boss], rules=[RefundRule, OwnBills, Broken, Quiet])


@dataclass
class New:
    owner: str
    total: int


@unit
class Bills:
    db: Db

    @query(path="/{id}", allow=BillCan.READ)
    async def one(self, bill: Bill) -> Bill:
        return bill

    @command(path="/", allow=BillCan.WRITE)
    async def add(self, body: New) -> Bill:
        return await self.db.add(Bill.of(body))

    @command(path="/{bill}/refund", allow=BillCan.REFUND)
    async def refund(self, bill: Bill, body: Refund, limit: Inject[Limit]) -> Bill:
        return await self.db.update(bill, total=bill.total - body.amount)

    @query(allow=SIGNED_IN)
    def me(self, user: Caller) -> list[str]:
        return sorted(user.permissions)

    @query(allow=BillCan.BROKEN)
    async def broken(self) -> int:
        return 1

    @query(allow=BillCan.QUIET)
    async def quiet(self) -> int:
        return 1

    @query(public=True)
    def open(self) -> int:
        return 1


@unit
class Mine:
    """All reads and writes of a route whose rule has `only`."""

    db: Db

    @query(path="/all", allow=BillCan.MINE)
    async def all(self) -> list[int]:
        return [bill.id for bill in await self.db.all(Bill)]

    @query(path="/one/{id}", allow=BillCan.MINE)
    async def one(self, bill: Bill) -> int:
        return bill.id

    @query(path="/numbers", allow=BillCan.MINE)
    async def numbers(self) -> list[int]:
        first = await self.db.first(Bill)
        counts = await self.db.counts(Bill, Bill.total > 0)
        return [await self.db.count(Bill), *counts, 0 if first is None else first.id]

    @command(path="/{what}/{id}", allow=BillCan.MINE)
    async def touch(self, what: str, id: int) -> str:
        db = self.db
        row = Bill(id=id, tenant_id=None, owner="x", total=0)
        match what:
            case "get":
                await db.get(Bill, id)
            case "lock":
                await db.get(Bill, id, lock=True)
            case "update":
                await db.update(row, total=1)
            case "delete":
                await db.delete(row)
            case "change":
                await db.change(Bill, id, Bill.total.increment(1))
            case "set":
                await db.set_many(Bill, Bill.total, {id: 1})
            case "lines":
                await db.counts_of(Line.bill_id, id, Line.id > 0)
            case "view":
                await db.load(BillView, id)
            case "sql":
                await db.sql(t"SELECT id FROM access_bills WHERE id = {id}", OnlyId)
        return "done"

    @stream(allow=BillCan.MINE)
    async def flow(self) -> AsyncIterator[int]:
        for bill in await self.db.all(Bill):
            yield bill.id


@dataclass
class OnlyId:
    id: int


TOKENS = {
    "viewer": Caller("acme", "ann", ("viewer",)),
    "staff": Caller("acme", "bob", ("staff",)),
    "boss": Caller("acme", "eve", ("boss",)),
    "beta": Caller("beta", "eve", ("boss",)),
    "plain": Caller("acme", "tom", ("bills:read",)),
    "nobody": Caller("acme", "nobody", ("viewer",)),
}


@contextlib.asynccontextmanager
async def shop_on(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Bill, Line)
    async with TestApp(App(Bills, Mine, tokens=TOKENS, config={"database": database})) as test:
        yield test


async def made(shop, token: str, owner: str, total: int) -> int:
    reply = await shop.call("Bills.add", data={"owner": owner, "total": total}, token=token)
    assert reply.status == 200, reply.json
    return reply.json["id"]


async def test_a_role_has_everything_of_its_bases(database):
    async with shop_on(database) as shop:
        names = {token: (await shop.call("Bills.me", token=token)).json for token in ("viewer", "staff", "boss", "plain")}
        assert names["viewer"] == ["bills:mine", "bills:read", "viewer"]
        assert names["staff"] == ["bills:mine", "bills:read", "bills:write", "staff"]
        assert names["boss"] == ["bills:broken", "bills:mine", "bills:quiet", "bills:read", "bills:refund", "bills:write", "boss"]
        assert names["plain"] == ["bills:read"]


async def test_the_role_the_row_and_the_rule_decide_in_this_order(database):
    async with shop_on(database) as shop:
        id = await made(shop, "staff", "ann", 100)

        async def refund(token, amount, bill=id):
            return (await shop.call("Bills.refund", {"bill": bill}, data={"amount": amount}, token=token)).status

        assert await refund("staff", 10) == 403
        assert await refund("staff", 10, id + 999) == 403  # the role comes before the row
        assert await refund("boss", 10, id + 999) == 404
        assert await refund("beta", 10) == 404  # another tenant
        assert await refund("boss", 101) == 403
        assert await refund("boss", 100) == 200
        assert await refund("boss", 1) == 403  # the rule saw the row as it is now
        assert (await shop.call("Bills.one", {"id": id}, token="viewer")).json["total"] == 0
        assert (await shop.call("Bills.one", {"id": id}, token="nope")).status == 401


async def test_a_rule_that_fails_says_no(database):
    async with shop_on(database) as shop:
        reply = await shop.call("Bills.broken", token="boss")
        assert reply.status == 403
        assert b"mistake" not in reply.body
        assert (await shop.call("Bills.quiet", token="boss")).status == 403


async def test_only_filters_every_read_and_write(database):
    async with shop_on(database) as shop:
        own, other = await made(shop, "staff", "ann", 5), await made(shop, "staff", "bob", 7)

        async def get(name, token, **values):
            reply = await shop.call(f"Mine.{name}", values, token=token)
            return reply.json if reply.status == 200 else reply.status

        assert await get("all", "viewer") == [own]
        assert sorted(await get("all", "boss")) == [own, other]
        assert await get("numbers", "viewer") == [1, 1, 1, own]
        assert await get("numbers", "beta") == [0, 0, 0, 0]
        assert (await get("one", "viewer", id=own), await get("one", "viewer", id=other)) == (own, 404)
        assert await get("all", "nobody") == 403  # `only` said False
        assert await get("flow", "viewer") == own

        async def touch(what, id, token="viewer"):
            return (await shop.call("Mine.touch", {"what": what, "id": id}, token=token)).status

        for what in ("get", "lock", "update", "change", "set", "lines", "view", "delete"):
            assert await touch(what, other) == 404, what
        assert sorted(await get("all", "boss")) == [own, other]
        for what in ("get", "lock", "update", "change", "set", "lines", "view", "delete"):
            assert await touch(what, own) == 200, what
        assert await get("all", "boss") == [other]
        assert await touch("sql", other) == 500  # refused: SQL by hand cannot be filtered
        assert await touch("sql", other, "boss") != 200  # a tenant database refuses it too


async def test_two_refunds_at_once_do_not_pass_the_same_check(database):
    async with shop_on(database) as shop:
        id = await made(shop, "staff", "ann", 100)
        replies = await asyncio.gather(*(
            shop.call("Bills.refund", {"bill": id}, data={"amount": 60}, token="boss") for _ in range(8)))
        assert sorted(reply.status for reply in replies) == [200] + [403] * 7
        assert (await shop.call("Bills.one", {"id": id}, token="viewer")).json["total"] == 40


async def test_a_cached_method_does_not_share_filtered_rows(database):
    @unit
    class Shared:
        db: Db

        @cached(ttl="1m", share="tenant")
        async def owners(self) -> list[str]:
            return [bill.owner for bill in await self.db.all(Bill)]

        @query(path="/", allow=BillCan.MINE)
        async def seen(self) -> list[str]:
            return await self.owners()

        @query(path="/every", allow=BillCan.READ)
        async def every(self) -> list[str]:
            return sorted(await self.owners())

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Bill, Line)
    app = App(Bills, Shared, tokens=TOKENS, config={"database": database}, provide=[access])
    async with TestApp(app) as shop:
        for owner in ("ann", "bob"):
            await made(shop, "staff", owner, 1)
        for _ in range(2):
            assert (await shop.call("Shared.every", token="viewer")).json == ["ann", "bob"]
            assert (await shop.call("Shared.seen", token="viewer")).json == ["ann"]
            assert (await shop.call("Shared.seen", token="staff")).json == ["bob"]


async def test_routes_without_python_check_roles_too(database):
    @unit
    class Fast:
        page = query(Bill, path="/", allow=BillCan.READ).newest().page(10)
        write = query(Bill, allow=BillCan.WRITE).update(Bill.total)

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Bill, Line)
    async with TestApp(App(Fast, tokens=TOKENS, config={"database": database}, provide=[access])) as test:
        assert (await test.call("Fast.page", token="viewer")).status == 200
        assert (await test.call("Fast.page", token="plain")).status == 200
        replies = {token: (await test.call("Fast.write", {"id": 1}, data={"total": 1}, token=token)).status
                   for token in ("viewer", "staff")}
        assert replies == {"viewer": 403, "staff": 404}


# Mistakes stop the app


def refused(*units, access=None, text, **options):
    provide = [] if access is None else [access]
    with pytest.raises(StartupError, match=text):
        App(*units, tokens=TOKENS, provide=provide, config={"database": {"name": "x", "user": "x"}}, **options)


def one(mark):
    """A unit with one route."""
    @unit
    class Thing:
        @mark
        async def go(self) -> int:
            return 1

    return Thing


def test_a_route_must_say_who_may_call_it():
    refused(one(query(path="/")), access=Access(roles=[Viewer]), text="does not say who may call it")
    App(one(query(path="/")), tokens=TOKENS, config={}, provide=[Access(rate=Rate(5))])  # no roles: as before


def test_a_permission_of_a_class_needs_access():
    @unit
    class Alone:
        @query(path="/", allow=type("LoneCan", (Can,), {"READ": "lone:read"}).READ)
        async def go(self) -> int:
            return 1

    Alone.__module__ = "test_access_nowhere"
    refused(Alone, text="the app has no Access")


def test_a_rule_that_is_not_listed_stops_the_app():
    refused(one(query(path="/", allow=BillCan.READ)), access=Access(roles=[Viewer], rules=[OwnBills]),
            text="RefundRule is a rule for 'bills:refund', but it is not in")


def test_a_rule_that_cannot_be_asked_stops_the_app():
    everything = Access(roles=[Boss], rules=[RefundRule, OwnBills, Broken, Quiet])
    refused(one(command(path="/", allow=BillCan.REFUND)), access=everything, text="loads none")

    @unit
    class NoBody:
        @command(path="/{id}", allow=BillCan.REFUND)
        async def go(self, bill: Bill) -> int:
            return 1

    @unit
    class Two:
        @command(path="/{one_id}/{two_id}", allow=BillCan.REFUND)
        async def go(self, one: Bill, two: Bill, body: Refund) -> int:
            return 1

    @unit
    class Raw:
        @raw("GET", "/", allow=BillCan.BROKEN)
        async def go(self, request: Request) -> Reply:
            return Reply(204)

    @unit
    class Native:
        page = query(Bill, path="/", allow=BillCan.MINE).newest().page(10)

    refused(NoBody, access=everything, text="the body of the route is another class")
    refused(Two, access=everything, text="more than one Bill")
    refused(Native, access=everything, text="runs without Python, so the rule OwnBills")
    refused(Raw, access=everything, text="is a raw route, so the rule Broken")


def test_plain_text_permissions_get_the_rules_too():
    everything = Access(roles=[Boss], rules=[RefundRule, OwnBills, Broken, Quiet])
    refused(one(command(path="/", allow="bills:refund")), access=everything, text="RefundRule decides with a Bill")
    refused(one(query(path="/", allow="boss")), access=everything, text="names the role boss")


@pytest.mark.parametrize("make, text", [
    (lambda: type("Empty", (Can,), {}), "has no permission"),
    (lambda: type("Twice", (Can,), {"A": "x", "B": "x"}), "is there twice"),
    (lambda: type("Bad", (Can,), {"A": "with space"}), "not a permission name"),
    (lambda: type("Text", (Role,), {"can": "bills:read"}), "Use the names of a Can class"),
    (lambda: type("Everybody", (Role,), {"can": SIGNED_IN}), "Use the names of a Can class"),
    (lambda: rule("bills:read"), "needs the names of a Can class"),
    (lambda: rule(), "needs the names of a Can class"),
    (lambda: rule(type("ACan", (Can,), {"A": "a"}).A)(type("Nothing", (), {})), "a method allow or only"),
    (lambda: Access(roles=["viewer"]), "no class of Role"),
    (lambda: Access(roles=[Viewer, Viewer]), "the same one twice"),
    (lambda: Access(rules=[Limit]), "Add @rule"),
    (lambda: Access(stored=True), "needs StoredRoles"),
    (lambda: Access(rate=5), "needs Rate"),
    (lambda: StoredRoles(refresh=0), "from 0.1 to 300"),
    (lambda: Cors(), "needs a website"),
    (lambda: Cors("shop.example.com"), "exact origins"),
])
def test_mistakes_in_the_declarations(make, text):
    with pytest.raises(StartupError, match=text):
        make()


def test_the_provider_is_a_plain_function():
    @provider
    def with_db(db: Db) -> Access:
        return Access()

    refused(one(query(path="/", public=True)), access=with_db, text="plain def without parameters")


async def test_cors_and_rate_come_from_access():
    @unit
    class Small:
        @query(path="/", allow=BillCan.READ)
        async def go(self) -> int:
            return 1

        @query(allow=BillCan.READ, rate=Rate(100))
        async def more(self) -> int:
            return 1

        @query(public=True, essential=True)
        def live(self) -> int:
            return 1

    all_ = Access(roles=[Viewer, Boss], rules=[RefundRule, OwnBills, Broken, Quiet], rate=Rate(2, per="hour"),
                  cors=Cors("https://shop.example.com"))
    async with TestApp(App(Small, tokens=TOKENS, config={}, provide=[all_])) as test:
        auth = ("authorization", "Bearer viewer")
        good = await test.request("GET", "/small", headers=[auth, ("origin", "https://shop.example.com")])
        assert dict(good.headers)["access-control-allow-origin"] == "https://shop.example.com"
        bad = await test.request("GET", "/small", headers=[auth, ("origin", "https://bad.example.com")])
        assert "access-control-allow-origin" not in dict(bad.headers)
        assert (await test.call("Small.go", token="viewer")).status == 429
        assert (await test.call("Small.go", token="plain")).status == 200  # another user
        assert [(await test.call("Small.more", token="viewer")).status for _ in range(4)] == [200] * 4
        assert [(await test.call("Small.live")).status for _ in range(4)] == [200] * 4


def test_a_row_in_the_path_needs_no_access(database):
    @unit
    class Plain:
        @query(path="/{id}")
        async def one(self, bill: Bill) -> Bill:
            return bill

    Plain.__module__ = "test_access_nowhere"
    App(Plain, tokens=TOKENS, config={"database": database})


async def test_the_guide_works(database, monkeypatch):
    """The first two samples of docs/dev/access.md, as they stand there."""
    # Its table `orders` has a tenant. Other test files have an `orders` without one, in the same process.
    monkeypatch.setattr(tenant, "_tables", dict(tenant._tables))
    text = (Path(__file__).parent.parent / "docs/dev/access.md").read_text(encoding="utf-8")
    first, second = (part.split("```", 1)[0] for part in text.split("```python\n")[1:3])
    module = types.ModuleType("access_guide")
    sys.modules[module.__name__] = module
    try:
        exec("from vector2 import Db, command, unit\n" + first + second, vars(module))  # noqa: S102 - our own guide
        async with open_db(Config({"database": database}).database) as db:
            await db.create_tables(module.Order)
            await db._run("INSERT INTO orders (tenant_id, owner, total) VALUES ('acme', 'ann', 50)", [])
        tokens = {name: Caller("acme", name, (name,)) for name in ("staff", "admin")}
        async with TestApp(App(module.Orders, tokens=tokens, config={"database": database})) as test:
            async def refund(who, amount):
                return (await test.call("Orders.refund", {"id": 1}, data={"amount": amount}, token=who)).status

            assert [await refund("staff", 5), await refund("admin", 51), await refund("admin", 50)] == [403, 403, 200]
    finally:
        del sys.modules[module.__name__]
