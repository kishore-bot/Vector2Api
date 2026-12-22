"""Transactional event guarantees exercised through HTTP/3 and PostgreSQL."""

import asyncio
import json
import logging
import os
import sys
from decimal import Decimal
from pathlib import Path
from uuid import UUID

import pytest

import vector2
from vector2 import (
    App, Caller, Contended, Db, Model, Secret, command, event, event_id, job_id,
    key, listen, live_events, publish, query, unit, unscoped,
)
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.data.batch import request
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.jobs.store import JobStore
from vector2.testing import TestApp


@event
class Placed:
    order_id: int
    total: Decimal
    note: str = ""


@unit
class Orders:
    publishes = (Placed,)
    attempts = 0

    @command(public=True)
    async def place(self, number: int, mode: str = "", note: str = "") -> str:
        identifier = await publish(Placed(order_id=number, total=Decimal("12.34"), note=note))
        self.attempts += 1
        if mode == "rollback":
            raise RuntimeError("roll back the test event")
        if mode == "retry" and self.attempts == 1:
            raise Contended("retry the test event")
        return identifier

    @command(public=True)
    async def bulk(self, size: int) -> list[str]:
        return [await publish(Placed(order_id=i, total=Decimal("0.01"))) for i in range(size)]

    @command
    async def publish_from_admin_scope(self, number: int) -> str:
        with unscoped():
            return await publish(Placed(order_id=number, total=Decimal("1")))


@unit
class Accounting:
    db: Db

    @listen(Placed, retries=1)
    async def book(self, order: Placed) -> None:
        assert isinstance(order.total, Decimal)
        await record(self.db, "accounting", order)


@unit
class Receipt:
    db: Db

    @listen(Placed)
    async def send(self, order: Placed) -> None:
        await record(self.db, "receipt", order)


@unit
class Delivery:
    db: Db

    @listen(Placed)
    async def notify(self, order: Placed) -> None:
        await record(self.db, "delivery", order)


@unit
class Broken:
    db: Db

    @listen(Placed, retries=0)
    async def reject(self, order: Placed) -> None:
        await record(self.db, "failing", order)
        raise RuntimeError(order.note)


async def record(db, listener, order):
    await db._run(
        "INSERT INTO event_effects (event_id, job_id, listener, order_id) VALUES ($1,$2,$3,$4)",
        [event_id(), job_id(), listener, order.order_id],
    )


async def seed(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        for sql in (KEYS_TABLE, *JOB_DDL, """CREATE TABLE event_effects (
            event_id text NOT NULL, job_id text NOT NULL, listener text NOT NULL, order_id bigint NOT NULL
        )"""):
            await db._run(sql, [])
    return settings


async def effects(settings):
    async with open_db(settings) as db:
        rows, _ = await db._run(
            "SELECT event_id, job_id, listener, order_id FROM event_effects ORDER BY order_id, listener", [],
        )
        return rows


def application(database, *listeners, pulse=False, tokens=None, **options):
    config = {
        "database": database, "jobs": {"lease_seconds": 2, "concurrency": 8},
        "pulse": {"enabled": pulse, "sample_every": 1},
    }
    return App(Orders, *listeners, config=config, tokens=tokens or {"fixture-caller": Caller("fixture")}, **options)


async def test_rollback_and_retried_command_publish_once(database):
    settings = await seed(database)
    async with TestApp(application(database, Accounting)) as test:
        reply = await test.call("Orders.place", {"number": 1, "mode": "rollback"})
        assert reply.status == 500
        assert list(test.published_events()) == []
        async with open_db(settings) as db:
            assert await JobStore(db).list() == []
        assert await test.run_due_jobs() == 0
    async with TestApp(application(database, Accounting)) as test:
        reply = await test.call("Orders.place", {"number": 2, "mode": "retry"})
        assert reply.status == 200 and UUID(reply.json)
        assert list(test.published_events()) == [{"id": reply.json, "event": "Placed"}]
        assert await test.run_due_jobs() == 1
        assert await test.run_due_jobs() == 0
    effect, = await effects(settings)
    assert effect["event_id"] == reply.json and effect["order_id"] == 2
    assert UUID(effect["job_id"]) != UUID(reply.json)


async def test_failure_rolls_back_one_listener_without_affecting_two_others(database, caplog, tmp_path):
    settings = await seed(database)
    caplog.set_level(logging.DEBUG)
    marker = "receipt fixture payload kept out of diagnostics"
    async with TestApp(application(database, Accounting, Receipt, Broken, pulse=True)) as test:
        reply = await test.call("Orders.place", {"number": 7, "note": marker})
        assert reply.status == 200
        assert list(test.published_events()) == [{"id": reply.json, "event": "Placed"}]
        assert await test.run_due_jobs() == 3
        assert await test.run_due_jobs() == 0
        pulse = test._jobs.pulse.records()
        assert pulse
        assert marker not in repr(pulse)
    rows = await effects(settings)
    assert [(r["event_id"], r["listener"]) for r in rows] == [
        (reply.json, "accounting"), (reply.json, "receipt"),
    ]
    async with open_db(settings) as db:
        dead, = await JobStore(db).list(dead=True)
        assert dead["name"] == "Event.Broken.reject" and dead["attempt"] == 1
        assert marker not in repr(dead) + caplog.text
    (tmp_path / "app.py").write_text(
        "import json, os\n"
        "from test_events import Accounting, Broken, Receipt, application\n"
        "app = application(json.loads(os.environ['VECTOR_TEST_EVENT_DATABASE']), Accounting, Receipt, Broken)\n",
        encoding="utf-8",
    )
    tests_dir = Path(__file__).resolve().parent
    env = os.environ | {
        "VECTOR_TEST_EVENT_DATABASE": json.dumps(database),
        # The folder vector2 was loaded from: the source tree or the installed wheel.
        "PYTHONPATH": os.pathsep.join((str(tests_dir), str(Path(vector2.__file__).resolve().parents[1]))),
    }
    child = await asyncio.create_subprocess_exec(
        sys.executable, "-m", "vector2.cli.main", "jobs", "dead", cwd=tmp_path, env=env,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    async with asyncio.timeout(10):
        out, err = await child.communicate()
    assert child.returncode == 0, err.decode()
    assert [row["name"] for row in json.loads(out)] == ["Event.Broken.reject"]
    assert marker.encode() not in out + err


async def test_slow_listener_has_its_own_deadline_without_delaying_fast_commit(database):
    settings = await seed(database)
    staged = asyncio.Event()

    @unit
    class SlowListener:
        db: Db

        @listen(Placed, retries=0, deadline="1s")
        async def slow(self, order: Placed) -> None:
            await record(self.db, "slow", order)
            staged.set()
            await asyncio.sleep(10)

    async with TestApp(application(database, SlowListener, Receipt)) as test:
        reply = await test.call("Orders.place", {"number": 4})
        assert reply.status == 200
        running = asyncio.create_task(test.run_due_jobs())
        try:
            async with asyncio.timeout(3):
                await staged.wait()
                while not (rows := await effects(settings)):
                    await asyncio.sleep(0.005)
                assert not running.done()
                assert [(r["event_id"], r["listener"]) for r in rows] == [(reply.json, "receipt")]
                assert await running == 2
        finally:
            await asyncio.gather(running, return_exceptions=True)
    async with open_db(settings) as db:
        dead, = await JobStore(db).list(dead=True)
        assert (dead["name"], dead["error_code"]) == ("Event.SlowListener.slow", "E_DEADLINE")
    assert [row["listener"] for row in await effects(settings)] == ["receipt"]


class TenantEntry(Model, tenant="tenant", table="event_tenant_entries"):
    id: int = key()
    tenant: str
    order_id: int


@unit
class TenantLedger:
    db: Db

    @listen(Placed)
    async def enter(self, order: Placed) -> None:
        caller = request().caller
        assert caller.user_id == f"{caller.tenant}-user"
        own = await self.db.count(TenantEntry)
        assert own == 1
        await record(self.db, caller.tenant, order)


async def test_mixed_tenant_listeners_keep_identity_and_restore_scope(database):
    settings = await seed(database)
    async with open_db(settings) as db:
        await db.create_tables(TenantEntry)
        await db._run(
            "INSERT INTO event_tenant_entries (tenant, order_id) VALUES ('left',0),('right',0),('other',0)", [],
        )
    tenants = ("left", "right")
    tokens = {tenant: Caller(tenant, f"{tenant}-user") for tenant in tenants}
    async with TestApp(application(database, TenantLedger, tokens=tokens)) as test:
        replies = await asyncio.gather(*(
            test.call("Orders.publish_from_admin_scope", {"number": i}, token=tenants[i % 2])
            for i in range(16)
        ))
        assert [reply.status for reply in replies] == [200] * 16
        assert await test.run_due_jobs() == 16
    rows = await effects(settings)
    assert [(r["event_id"], r["listener"], r["order_id"]) for r in rows] == [
        (reply.json, tenants[i % 2], i) for i, reply in enumerate(replies)
    ]


@unit
class Chain:
    db: Db
    publishes = (Placed,)

    @listen(Placed, retries=0)
    async def next(self, order: Placed) -> None:
        await record(self.db, "chain", order)
        await publish(Placed(order_id=order.order_id + 1, total=order.total))

    @command(public=True)
    async def start(self) -> str:
        return await publish(Placed(order_id=0, total=Decimal("1")))


async def test_chain_stops_at_documented_depth(database):
    settings = await seed(database)
    async with TestApp(App(Chain, config={"database": database})) as test:
        assert (await test.call("Chain.start")).status == 200
        assert await test.run_due_jobs(max_jobs=32) == 17
        assert await test.run_due_jobs(max_jobs=32) == 0
        assert len(test.published_events()) == 17
    assert [row["order_id"] for row in await effects(settings)] == list(range(16))
    async with open_db(settings) as db:
        dead, = await JobStore(db).list(dead=True)
        assert dead["name"] == "Event.Chain.next"


async def test_adding_a_listener_during_rolling_deploy_keeps_existing_deliveries(database):
    settings = await seed(database)
    async with (TestApp(application(database, Accounting)) as old,
                TestApp(application(database, Accounting, Receipt)) as new):
        early = await old.call("Orders.place", {"number": 0})
        later = await new.call("Orders.place", {"number": 1})
        assert early.status == later.status == 200
        assert await old.run_due_jobs() == 2
        assert await new.run_due_jobs() == 1
        assert await old.run_due_jobs() == await new.run_due_jobs() == 0
    assert [(r["event_id"], r["listener"]) for r in await effects(settings)] == [
        (early.json, "accounting"), (later.json, "accounting"), (later.json, "receipt"),
    ]


async def test_local_live_reader_waits_for_commit_and_never_backpressures_publisher(database):
    await seed(database)
    ready, first, resume = asyncio.Event(), asyncio.Event(), asyncio.Event()
    staged, commit = asyncio.Event(), asyncio.Event()

    @unit
    class Reader:
        publishes = (Placed,)

        @query
        async def read(self) -> list[int]:
            events = aiter(live_events(Placed, buffer=1))
            try:
                reading = asyncio.create_task(anext(events))
                await asyncio.sleep(0)
                ready.set()
                initial = await reading
                first.set()
                await resume.wait()
                values = [initial.order_id, (await anext(events)).order_id]
                try:
                    values.append((await asyncio.wait_for(anext(events), timeout=0.05)).order_id)
                except TimeoutError:
                    pass
                return values
            finally:
                await events.aclose()

        @command
        async def send(self, number: int) -> str:
            identifier = await publish(Placed(order_id=number, total=Decimal("1")))
            if number == 99:
                raise RuntimeError("roll back the live event")
            if number == 0:
                staged.set()
                await commit.wait()
            return identifier

    tokens = {tenant: Caller(tenant) for tenant in ("left", "right")}
    config = {"database": database}
    async with (TestApp(App(Reader, tokens=tokens, config=config)) as test,
                TestApp(App(Reader, tokens=tokens, config=config)) as other_worker):
        reader = asyncio.create_task(test.call("Reader.read", token="left"))
        publisher = None
        try:
            async with asyncio.timeout(5):
                await ready.wait()
                assert (await test.call("Reader.send", {"number": 99}, token="left")).status == 500
                assert (await test.call("Reader.send", {"number": 98}, token="right")).status == 200
                assert (await other_worker.call("Reader.send", {"number": 97}, token="left")).status == 200
                assert not first.is_set()
                publisher = asyncio.create_task(test.call("Reader.send", {"number": 0}, token="left"))
                await staged.wait()
                assert not first.is_set()
                commit.set()
                assert (await publisher).status == 200
                await first.wait()
                for i in range(1, 9):
                    assert (await test.call("Reader.send", {"number": i}, token="left")).status == 200
                assert not reader.done()
                assert await test.run_due_jobs() == 0
                resume.set()
                reply = await reader
                assert reply.status == 200 and len(reply.json) == 2
                assert reply.json[0] == 0 and reply.json[1] in range(1, 9)
        finally:
            commit.set()
            resume.set()
            reader.cancel()
            await asyncio.gather(reader, return_exceptions=True)
            if publisher is not None:
                await asyncio.gather(publisher, return_exceptions=True)


async def test_broker_retry_uses_same_event_and_job_id(database):
    await seed(database)

    class TestBroker:
        def __init__(self):
            self.deliveries = []

        async def send(self, identifier, order):
            self.deliveries.append((identifier, event_id(), job_id(), order.order_id))
            if len(self.deliveries) == 1:
                raise OSError("broker acknowledged late")

    relay = TestBroker()
    async with TestApp(application(database, Accounting, relay=relay)) as test:
        reply = await test.call("Orders.place", {"number": 23})
        assert reply.status == 200
        assert await test.run_due_jobs() == 2
        test.advance_jobs("1h")
        assert await test.run_due_jobs() == 1
        assert await test.run_due_jobs() == 0
    first, second = relay.deliveries
    assert first == second and first[:2] == (reply.json, reply.json) and first[-1] == 23
    assert UUID(first[2]) != UUID(reply.json)


def test_unknown_listener_type_and_duplicate_event_name_are_startup_errors(database):
    with pytest.raises(StartupError, match="owning unit's publishes"):
        App(Accounting, config={"database": database})

    OtherPlaced = event(type("Placed", (), {"__annotations__": {"item": int}}))

    @unit
    class OtherOrders:
        publishes = (OtherPlaced,)

        @command(public=True)
        async def second(self) -> str:
            return await publish(OtherPlaced(item=1))

    with pytest.raises(StartupError, match="Event Placed is declared more than once"):
        application(database, Accounting, OtherOrders)


async def test_payload_limit_and_secret_apply_before_any_delivery(database):
    settings = await seed(database)

    @event
    class Private:
        note: str

    @unit
    class PrivateOrders:
        publishes = (Private,)

        @command(public=True)
        async def issue(self, large: bool) -> str:
            value = "x" * 65537 if large else Secret("event secret fixture")
            return await publish(Private(note=value))

    async with TestApp(App(PrivateOrders, config={"database": database})) as test:
        for large in (False, True):
            reply = await test.call("PrivateOrders.issue", {"large": large})
            assert reply.status >= 400
            assert "event secret fixture" not in repr(reply.json)
        assert list(test.published_events()) == []
        assert await test.run_due_jobs() == 0
    async with open_db(settings) as db:
        assert await JobStore(db).list() == []
