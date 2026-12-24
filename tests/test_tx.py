"""Transactions, savepoints, locks, versions, atomic changes, idempotency keys."""

import asyncio
import contextlib
import contextvars
import hashlib
import json
import logging
from dataclasses import dataclass, field
from typing import Annotated

import pytest
from conftest import Reply
from vector2.data.migrate.catalog import KEYS_TABLE

from vector2 import (
    App,
    Caller,
    Conflict,
    Contended,
    DatabaseError,
    Db,
    Invalid,
    Model,
    NotFound,
    Select,
    StartupError,
    Unique,
    command,
    key,
    outside,
    unit,
    version,
)
from vector2.config.settings import Config
from vector2.core.idempotency import client_key
from vector2.data.db import open_db
from vector2.data.page import plan_page

TOKENS = {"blue": Caller("blue"), "green": Caller("green"),
          "alice": Caller("blue", "alice"), "bob": Caller("blue", "bob")}


class Stock(Model):
    id: int = key()
    name: Annotated[str, Unique()]
    quantity: int
    version: int = version()


class Sale(Model):
    id: int = key()
    tenant: str
    product: int
    quantity: int


@dataclass
class Buy:
    product: int
    quantity: int


@dataclass
class Pair:
    first: int
    second: int
    notes: list[str] = field(default_factory=list)


STATE: dict = {}


@unit
class Shop:
    db: Db

    @command
    async def buy(self, buy: Buy, caller: Caller) -> Sale:
        await self.db.change(Stock, buy.product, Stock.quantity.decrement(buy.quantity))
        sale = await self.db.add(Sale(tenant=caller.tenant, product=buy.product, quantity=buy.quantity))
        if buy.quantity == 13:
            raise Invalid("13 is unlucky")
        return sale

    @command
    async def swap(self, pair: Pair) -> int:
        """Locks two rows. Two of them in the other order make a deadlock."""
        STATE["runs"] += 1
        assert pair.notes == [], "a second try gets the body as it was sent"
        pair.notes.append("seen")
        await self.db.get(Stock, pair.first, lock=True)
        STATE["locked"] += 1
        if STATE["locked"] == 2:
            STATE["both"].set()
        await STATE["both"].wait()
        if STATE.get("mail"):
            outside("mail")
        await self.db.get(Stock, pair.second, lock=True)
        return STATE["runs"]

    @command(idempotent=True)
    async def pay(self, buy: Buy, caller: Caller) -> Sale:
        STATE["paid"] += 1
        STATE["client_key"] = client_key()
        if gate := STATE.get("gate"):
            await gate.wait()
        return await self.db.add(Sale(tenant=caller.tenant, product=buy.product, quantity=buy.quantity))

    @command
    async def slow(self, caller: Caller) -> None:
        await self.db.add(Sale(tenant=caller.tenant, product=0, quantity=99))
        await self.db._run("SELECT pg_sleep(3)", [])

    @command
    async def leak(self) -> None:
        async def later():
            await STATE["go"].wait()
            try:
                await self.db.all(Stock)
            except DatabaseError as e:
                STATE["late"].set_result(str(e))

        STATE["task"] = asyncio.create_task(later())

    @command(isolation="serializable")
    async def level(self) -> str:
        rows, _ = await self.db._run("SELECT current_setting('transaction_isolation') AS level", [])
        return rows[0]["level"]

    @command
    async def dawdle(self) -> None:
        await self.db.all(Stock)
        await asyncio.sleep(STATE["nap"])
        await self.db.all(Stock)


async def post(tls, port, path, body=None, token="blue", key=None, wait=None) -> Reply:
    options = ["-X", "POST"]
    if body is not None:
        options += ["-H", "Content-Type: application/json", "--data", json.dumps(body)]
    if key is not None:
        options += ["-H", f"Idempotency-Key: {key}"]
    if wait is not None:
        options += ["--max-time", str(wait)]
    process = await tls.start(port, path, *options, "-w", "\n%{http_code}", token=token)
    out, _ = await process.communicate()
    text, _, status = out.decode().rpartition("\n")
    return Reply(int(status), text)


async def open_transactions(db: Db) -> int:
    """Other connections to this database that are inside a transaction."""
    rows, _ = await db._run(
        "SELECT count(*) AS n FROM pg_stat_activity WHERE datname = current_database() "
        "AND xact_start IS NOT NULL AND pid <> pg_backend_pid()", []
    )
    return rows[0]["n"]


async def names(db: Db) -> list[str]:
    return [stock.name for stock in await db.all(Select(Stock).order(Stock.name))]


async def test_versions_and_atomic_changes(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Stock, Sale)
        pen = await db.add(Stock(name="pen", quantity=3))
        assert pen.version == 1
        fresh = await db.update(pen, quantity=4)
        assert (fresh.quantity, fresh.version) == (4, 2)
        # Somebody read the row before this change: theirs would be lost.
        with pytest.raises(Conflict, match="changed by somebody else"):
            await db.update(pen, quantity=5)
        with pytest.raises(Conflict, match="changed by somebody else"):
            await db.delete(pen)
        with pytest.raises(TypeError, match="counts by itself"):
            await db.update(fresh, version=7)
        assert (await db.get(Stock, pen.id)).quantity == 4

        less = await db.change(Stock, pen.id, Stock.quantity.decrement(4))
        assert (less.quantity, less.version) == (0, 3)
        with pytest.raises(Conflict, match="quantity: not enough"):
            await db.change(Stock, pen.id, Stock.quantity.decrement())
        more = await db.change(Stock, pen.id, Stock.quantity.increment(3, most=3))
        assert more.quantity == 3
        with pytest.raises(Conflict):
            await db.change(Stock, pen.id, Stock.quantity.increment(most=3))
        # More than there is, by more than one.
        with pytest.raises(Conflict):
            await db.change(Stock, pen.id, Stock.quantity.decrement(5))
        below = await db.change(Stock, pen.id, Stock.quantity.decrement(5, least=-2))
        assert below.quantity == -2
        with pytest.raises(NotFound):
            await db.change(Stock, 999, Stock.quantity.decrement())
        for wrong in (0, -1, True, "1"):
            with pytest.raises(ValueError):
                Stock.quantity.decrement(wrong)
        with pytest.raises(TypeError):
            await db.change(Stock, pen.id, Sale.quantity.decrement())
        with pytest.raises(TypeError, match="once"):
            await db.change(Stock, pen.id, Stock.quantity.decrement(), Stock.quantity.increment())
        await db.delete(below)
        with pytest.raises(NotFound):
            await db.delete(below)

        # Many at once: never more than there is, never one lost.
        box = await db.add(Stock(name="box", quantity=10))
        tries = [db.change(Stock, box.id, Stock.quantity.decrement()) for _ in range(25)]
        results = await asyncio.gather(*tries, return_exceptions=True)
        assert sum(not isinstance(r, BaseException) for r in results) == 10
        assert all(isinstance(r, Conflict) for r in results if isinstance(r, BaseException))
        box = await db.get(Stock, box.id)
        assert (box.quantity, box.version) == (0, 11)


async def test_transactions_savepoints_and_locks(database) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Stock, Sale)
        async with db.transaction():
            first = await db.add(Stock(name="a", quantity=1))
            with contextlib.suppress(RuntimeError):
                async with db.transaction():
                    await db.add(Stock(name="b", quantity=1))
                    raise RuntimeError
            with contextlib.suppress(Conflict):
                async with db.transaction():
                    await db.add(Stock(name="a", quantity=2))
            await db.add(Stock(name="c", quantity=1))
        assert await names(db) == ["a", "c"]

        # A failure without a savepoint: the database refuses the rest, and
        # the transaction is never reported as stored.
        with pytest.raises(DatabaseError, match="earlier statement"):
            async with db.transaction():
                with contextlib.suppress(Conflict):
                    await db.add(Stock(name="a", quantity=2))
                await db.add(Stock(name="d", quantity=1))
        with pytest.raises(DatabaseError, match="earlier statement"):
            async with db.transaction():
                with contextlib.suppress(Conflict):
                    await db.add(Stock(name="a", quantity=2))
        with pytest.raises(RuntimeError):
            async with db.transaction():
                await db.add(Stock(name="e", quantity=1))
                raise RuntimeError
        assert await names(db) == ["a", "c"]

        async with db.transaction("serializable"):
            rows, _ = await db._run("SELECT current_setting('transaction_isolation') AS level", [])
            assert rows == [{"level": "serializable"}]
            with pytest.raises(TypeError, match="isolation of its transaction"):
                async with db.transaction("read committed"):
                    pass
        with pytest.raises(DatabaseError) as refused:
            async with db.transaction(read_only=True):
                await db.add(Stock(name="f", quantity=1))
        assert refused.value.code == "25006"

        # Two tasks of one transaction: a savepoint keeps the other waiting,
        # so its rollback undoes nothing of the other.
        async def part(name: str, fail: bool) -> None:
            async with db.transaction():
                await db.add(Stock(name=name, quantity=1))
                await asyncio.sleep(0.05)
                if fail:
                    raise RuntimeError(name)

        async with db.transaction():
            done = await asyncio.gather(part("f", True), part("g", False), return_exceptions=True)
            plain = asyncio.create_task(db.add(Stock(name="h", quantity=1)))
            async with db.transaction():
                await db.add(Stock(name="i", quantity=1))
                await asyncio.sleep(0.05)
                assert not plain.done(), "waits for the savepoint"
            await plain
        assert [type(d) for d in done] == [RuntimeError, type(None)]
        assert await names(db) == ["a", "c", "g", "h", "i"]

        # Locks need a transaction, and suit neither count() nor pages.
        locked = Select(Stock).order(Stock.name).lock()
        with pytest.raises(TypeError, match="needs a transaction"):
            await db.all(locked)
        with pytest.raises(TypeError, match="needs a transaction"):
            await db.get(Stock, first.id, lock=True)
        with pytest.raises(TypeError, match="no lock"):
            await db.count(locked)
        with pytest.raises(StartupError, match="cannot lock"):
            plan_page(locked.page(5), "Shop.locked", False)
        with pytest.raises(TypeError):
            Select(Stock).lock(nowait=True, skip_locked=True)

        async def elsewhere(how: dict) -> list[str]:
            async with db.transaction():
                return [s.name for s in await db.all(Select(Stock).order(Stock.name).lock(**how))]

        def alone(how: dict) -> asyncio.Task:
            return asyncio.create_task(elsewhere(how), context=contextvars.Context())

        async with db.transaction():
            await db.get(Stock, first.id, lock=True)
            with pytest.raises(Conflict, match="holds a lock"):
                await alone({"nowait": True})
            assert await alone({"skip_locked": True}) == ["c", "g", "h", "i"]
            waiting = alone({})
            await asyncio.sleep(0.1)
            assert not waiting.done()
        assert await waiting == ["a", "c", "g", "h", "i"]

        # The engine itself refuses a transaction that has ended.
        loop = asyncio.get_running_loop()
        begun = loop.create_future()
        tx_id = db._native.begin("read committed", False, 5.0, begun)
        await begun
        ended = loop.create_future()
        db._native.finish(tx_id, True, ended)
        await ended
        late = loop.create_future()
        db._native.run("SELECT 1", [], False, late, None, tx_id)
        with pytest.raises(DatabaseError, match="has ended"):
            await late
        rows, _ = await db._run(
            "SELECT count(*) AS n FROM pg_stat_activity WHERE state LIKE 'idle in transaction%'", [],
        )
        assert rows == [{"n": 0}]


async def test_commands_run_in_one_transaction(database, tls, caplog) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db._run(KEYS_TABLE, [])
        await db.create_tables(Stock, Sale)
        pen = await db.add(Stock(name="pen", quantity=20))
        ink = await db.add(Stock(name="ink", quantity=20))
    settings = database | {"long_transaction": 0.2}
    app = App(Shop, config={"database": settings}, tokens=TOKENS)
    STATE.clear()
    STATE.update(runs=0, locked=0, both=asyncio.Event(), paid=0)
    caplog.set_level(logging.INFO, "vector2")
    async with app.serve(**tls.files) as server:
        port = server.port
        db = app._graph.values[app._graph.keys_db]

        # Committed when it returns, rolled back when it raises.
        bought = await post(tls, port, "/shop/buy", {"product": pen.id, "quantity": 2})
        assert bought.status == 200, bought.body
        unlucky = await post(tls, port, "/shop/buy", {"product": pen.id, "quantity": 13})
        assert (unlucky.status, unlucky.error) == (400, "E_VALIDATION")
        assert (await db.get(Stock, pen.id)).quantity == 18
        assert [s.quantity for s in await db.all(Sale)] == [2]
        empty = await post(tls, port, "/shop/buy", {"product": pen.id, "quantity": 19})
        assert (empty.status, empty.error) == (409, "E_CONFLICT")

        level = await post(tls, port, "/shop/level")
        assert level.json == "serializable"

        # A deadlock: one of the two runs again, with its body as it was sent.
        both = await asyncio.gather(
            post(tls, port, "/shop/swap", {"first": pen.id, "second": ink.id}),
            post(tls, port, "/shop/swap", {"first": ink.id, "second": pen.id}),
        )
        assert [reply.status for reply in both] == [200, 200], both
        assert STATE["runs"] == 3
        assert "runs again after a conflict" in caplog.text

        # After a call outside the database it never runs again.
        STATE.update(runs=0, locked=0, both=asyncio.Event(), mail=True)
        caplog.clear()
        both = await asyncio.gather(
            post(tls, port, "/shop/swap", {"first": pen.id, "second": ink.id}),
            post(tls, port, "/shop/swap", {"first": ink.id, "second": pen.id}),
        )
        assert sorted(reply.status for reply in both) == [200, 409], both
        assert STATE["runs"] == 2
        assert "mail is called inside a transaction" in caplog.text
        assert "the transaction took" in caplog.text  # each waited for the deadlock

        # A client that leaves: the transaction is rolled back, and no
        # connection stays inside it.
        left = await post(tls, port, "/shop/slow", wait=0.5)
        assert left.status == 0
        # pg_sleep(3) would still run if nothing was cancelled.
        async with asyncio.timeout(2):
            while await open_transactions(db):
                await asyncio.sleep(0.02)
        assert [s.quantity for s in await db.all(Sale)] == [2]

        # A task that outlives its command cannot use its transaction.
        STATE.update(go=asyncio.Event(), late=asyncio.get_running_loop().create_future())
        assert (await post(tls, port, "/shop/leak")).status == 200
        STATE["go"].set()
        assert "has ended" in await asyncio.wait_for(STATE["late"], 5)

        # The same key and request: one run, the same bytes.
        once = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}, key="order-1")
        assert STATE["client_key"] == "order-1"
        again = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}, key="order-1")
        assert (once.status, again.status) == (200, 200)
        assert again.body == once.body
        assert STATE["paid"] == 1
        # Other spaces and another field order are the same request.
        spaced = await post(tls, port, "/shop/pay", {"quantity": 5, "product": 1}, key="order-1")
        assert (spaced.status, spaced.body) == (200, once.body)
        # A key stored before the canonical digest still matches its request.
        legacy = hashlib.sha256(b"POST /shop/pay?\n" + json.dumps({"product": 1, "quantity": 5}).encode()).hexdigest()
        async with open_db(Config({"database": database}).database) as keys_db:
            await keys_db._run("UPDATE vector2_idempotency SET digest = $1 WHERE key = 'order-1' AND tenant = 'blue'", [legacy])
        old = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}, key="order-1")
        assert (old.status, old.body) == (200, once.body)
        other = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 6}, key="order-1")
        assert (other.status, other.error) == (422, "E_IDEMPOTENCY_KEY")
        # The key belongs to the tenant: another one runs on its own.
        green = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}, token="green", key="order-1")
        assert green.status == 200 and green.json["tenant"] == "green"
        assert STATE["paid"] == 2
        for bad in ("has space", "x" * 256):
            wrong = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}, key=bad)
            assert wrong.status == 400
            assert wrong.json["error"]["fields"][0]["in"] == "header"
        plain = [await post(tls, port, "/shop/pay", {"product": 1, "quantity": 5}) for _ in range(2)]
        assert STATE["client_key"] is None
        assert [reply.status for reply in plain] == [200, 200]
        assert STATE["paid"] == 4
        # While the first one runs, the second one with the key is refused.
        STATE["gate"] = asyncio.Event()
        first = asyncio.create_task(post(tls, port, "/shop/pay", {"product": 2, "quantity": 1}, key="k2"))
        while STATE["paid"] < 5:
            await asyncio.sleep(0.01)
        busy = await post(tls, port, "/shop/pay", {"product": 2, "quantity": 1}, key="k2")
        assert (busy.status, busy.error) == (409, "E_CONFLICT")
        STATE["gate"].set()
        assert (await first).status == 200
        later = await post(tls, port, "/shop/pay", {"product": 2, "quantity": 1}, key="k2")
        assert later.body == (await first).body
        assert STATE["paid"] == 5
        # After a day the key may come again, with another request.
        await db.sql(t"UPDATE vector2_idempotency SET made = now() - interval '25 hours' WHERE key = 'order-1'")
        renewed = await post(tls, port, "/shop/pay", {"product": 1, "quantity": 7}, key="order-1")
        assert renewed.status == 200 and renewed.json["quantity"] == 7
        assert (await post(tls, port, "/shop/pay", {"product": 1, "quantity": 7}, key="order-1")).body == renewed.body
        assert STATE["paid"] == 6
        # One buy and six runs of pay. The slow one was rolled back.
        sales = await db._dicts(t"SELECT count(*) AS n FROM {Sale}")
        assert sales == [{"n": 7}]
        replies = [await post(tls, port, "/shop/pay", {"product": 1, "quantity": 7},
                              token=user, key="order-1") for user in ("alice", "alice", "bob")]
        assert all(reply.status == 200 for reply in replies)
        assert replies[0].body == replies[1].body != replies[2].body
        assert STATE["paid"] == 8


async def test_a_transaction_has_a_time_limit(database, tls, caplog) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Stock, Sale)
    settings = database | {"transaction_timeout": 0.3, "long_transaction": 0.05}
    app = App(Shop, config={"database": settings}, tokens=TOKENS)
    STATE.clear()
    async with app.serve(**tls.files) as server:
        STATE["nap"] = 0.1
        caplog.set_level(logging.WARNING, "vector2")
        assert (await post(tls, server.port, "/shop/dawdle")).status == 200
        assert "Shop.dawdle: the transaction took" in caplog.text
        STATE["nap"] = 0.6
        late = await post(tls, server.port, "/shop/dawdle")
        assert (late.status, late.error) == (504, "E_DEADLINE"), late.body


async def test_a_key_is_never_run_twice_under_a_snapshot(database) -> None:
    """Under repeatable read and serializable the snapshot can be older than
    the key. The claim then fails as a conflict, and a new try sees the answer."""
    settings = Config({"database": database}).database
    async with open_db(settings) as db, open_db(settings) as other:
        await db._run(KEYS_TABLE, [])
        for number, level in enumerate(("repeatable read", "serializable")):
            key = f"race-{number}"
            with pytest.raises(Contended):
                async with db.transaction(level):
                    await db._dicts(t"SELECT 1")  # the snapshot
                    await other._run(
                        "INSERT INTO vector2_idempotency (tenant, route, key, digest, answer) "
                        "VALUES ('blue', 'Shop.pay', $1, 'd', '\"done\"')",
                        [key],
                        alone=True,
                    )
                    await db._claim("blue", "Shop.pay", key, "d", "legacy")
            async with db.transaction(level):
                assert str(await db._claim("blue", "Shop.pay", key, "d", "legacy")) == '"done"'


def test_an_idempotent_command_is_not_public() -> None:
    @unit
    class Open:
        db: Db

        @command(public=True, idempotent=True)
        async def pay(self) -> None:
            pass

    with pytest.raises(StartupError, match="cannot be public"):
        App(Open, config={"database": {"name": "x", "user": "x"}})
