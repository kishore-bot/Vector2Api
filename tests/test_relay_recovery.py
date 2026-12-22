"""Broker outage recovery and bounded operator retries on PostgreSQL."""

import argparse
import asyncio

import pytest

from test_events import Orders, seed
from vector2 import App, Caller, event_id, job_id
from vector2.cli.jobs import _operate, command, register
from vector2.core.errors import CliError, StartupError
from vector2.data.db import open_db
from vector2.jobs.store import JobStore
from vector2.testing import TestApp


class Broker:
    def __init__(self):
        self.available = False
        self.calls = []
        self.accepted = []

    async def send(self, identifier, order):
        self.calls.append((identifier, job_id()))
        if not self.available:
            raise OSError("broker unavailable")
        assert event_id() == identifier
        self.accepted.append(order.order_id)


async def test_default_relay_survives_an_hour_at_minimum_jitter(database, monkeypatch):
    await seed(database)
    broker = Broker()
    monkeypatch.setattr("vector2.jobs.runner.random.uniform", lambda lower, upper: lower)
    app = App(Orders, relay=broker, tokens={"fixture": Caller("fixture")}, config={
        "database": database, "jobs": {"retry_base_seconds": 0.01, "retry_max_seconds": 0.01},
    })
    async with TestApp(app) as test:
        reply = await test.call("Orders.place", {"number": 41})
        assert reply.status == 200
        async with open_db(app._config.database) as db:
            await db._run("UPDATE vector2_jobs SET retries = 3", [], internal=True)
        assert await test.run_due_jobs() == 1
        assert await test.run_due_jobs() == 0
        elapsed = 0
        for attempt in range(20):
            delay = min(300, 30 * 2**attempt) * 0.75
            elapsed += delay
            test.advance_jobs(delay)
            broker.available = elapsed > 3600
            assert await test.run_due_jobs() == 1
            if broker.available:
                break
        assert elapsed > 3600 and broker.accepted == [41]
        assert len(broker.calls) > 4
        assert set(broker.calls) == {(reply.json, broker.calls[0][1])}
    async with open_db(app._config.database) as db:
        assert await JobStore(db).list(dead=True) == []


async def test_relay_policy_and_retry_all_can_restore_dead_letters(database, capsys):
    await seed(database)

    class SlowBroker(Broker):
        async def send(self, identifier, order):
            if not self.available:
                await asyncio.sleep(10)
            await super().send(identifier, order)

    broker = SlowBroker()
    config = {"database": database, "relay": {"retries": 0, "deadline_seconds": 0.1, "concurrency": 3}}
    app = App(Orders, relay=broker, config=config, tokens={"fixture": Caller("fixture")})
    name = "Event.Relay.Placed"
    relay = app._graph.jobs[name]
    assert (relay.retries, relay.deadline, relay.concurrency) == (0, 0.1, 3)
    with pytest.raises(StartupError, match="concurrency"):
        App(Orders, relay=broker, config=config | {"relay": {"concurrency": 0}})

    async with TestApp(app) as test:
        assert (await test.call("Orders.bulk", {"size": 5})).status == 200
        assert await test.run_due_jobs() == 5
        async with open_db(app._config.database) as db:
            store = JobStore(db)
            dead = await store.list(dead=True)
            assert len(dead) == 5
            assert all(row["name"] == name and row["attempt"] == 1 for row in dead)
            # A different job must stay dead during the bulk retry.
            other_id = await store.enqueue("Other.job", "schema", "{}", retries=0, priority=0)
            claim = await store.claim(["Other.job"], 30)
            assert await store.fail(claim, error=("Error", "E_TEST", "Other.job"))

        args = argparse.Namespace(action="retry-all", name=name, batch_size=2)
        await _operate(app, args)
        assert capsys.readouterr().out == f"requeued 5 dead jobs for {name}\n"
        broker.available = True
        assert await test.run_due_jobs() == 5
        assert sorted(broker.accepted) == list(range(5))
        assert {identifier for _, identifier in broker.calls} == {row["id"] for row in dead}
        async with open_db(app._config.database) as db:
            assert [row["id"] for row in await JobStore(db).list(dead=True)] == [other_id]


@pytest.mark.parametrize("flavor", ["uat", "release"])
def test_retry_all_requires_exact_confirmation_before_loading_app(flavor, monkeypatch):
    from vector2.cli import jobs

    parser = argparse.ArgumentParser()
    register(parser.add_subparsers(required=True))
    args = parser.parse_args(["jobs", "retry-all", "Event.Relay.Placed", "--flavor", flavor])
    loaded = []

    def load(path):
        loaded.append(path)
        raise CliError("configured confirmation accepted")

    monkeypatch.setattr(jobs, "load_app", load)
    with pytest.raises(CliError, match="--confirm"):
        command(args)
    args.confirm = "Event.Relay.Other"
    with pytest.raises(CliError, match="--confirm"):
        command(args)
    assert not loaded
    args.confirm = args.name
    with pytest.raises(CliError, match="confirmation accepted"):
        command(args)
    assert loaded == ["app.py"]
