"""Report orphaned work and drain it after explicit job and listener renames."""

import argparse
import logging

import pytest

from test_events import Accounting, Orders, Placed, effects, record, seed
from vector2 import App, Caller, Db, command, job, job_id, listen, unit
from vector2.devtools.guard.task import _contracts
from vector2.cli.jobs import _operate
from vector2.core.errors import StartupError
from vector2.data.db import open_db
from vector2.jobs.store import JobStore
from vector2.testing import TestApp


@unit
class Before:
    @job
    async def deliver(self, note: str) -> None:
        raise AssertionError("this version should only queue work")

    @command(public=True)
    async def queue(self, note: str) -> str:
        return await self.deliver.later(note)


@unit
class After:
    @job(aliases=("Before.deliver",))
    async def deliver(self, note: str) -> None:
        deliveries.append((job_id(), note))

    @command(public=True)
    async def queue(self, note: str) -> str:
        return await self.deliver.later(note)


@unit
class NewAccounting:
    db: Db

    @listen(Placed, aliases=("Accounting.book",))
    async def reconcile(self, order: Placed) -> None:
        await record(self.db, "reconciled", order)


@unit
class Unrelated:
    @job
    async def noop(self) -> None:
        pass


deliveries = []


async def test_reports_and_recovers_renamed_jobs_and_listeners(database, capsys, caplog):
    settings = await seed(database)
    config = {"database": database}
    payload = "private fixture"
    deliveries.clear()
    tokens = {"fixture": Caller("fixture")}
    async with TestApp(App(Orders, Before, Accounting, config=config, tokens=tokens)) as test:
        old_jobs = [(await test.call("Before.queue", {"note": payload})).json for _ in range(2)]
        old_event = (await test.call("Orders.place", {"number": 1, "note": payload})).json

    current = App(Orders, Unrelated, config=config, tokens=tokens)
    with caplog.at_level(logging.WARNING, logger="vector2"):
        async with current.serve_jobs(manual=True, persist_pulse=False) as worker:
            assert await worker.run_due() == 0
    assert "Before.deliver has 2 unfinished rows" in caplog.text
    assert "Event.Accounting.book has 1 unfinished rows" in caplog.text
    assert payload not in caplog.text
    # Aggregation covers all waiting rows independently of the bounded list.
    await _operate(current, argparse.Namespace(action="list", limit=1))
    captured = capsys.readouterr()
    assert "Before.deliver has 2 unfinished rows" in captured.err
    assert "Event.Accounting.book has 1 unfinished rows" in captured.err
    assert payload not in captured.out + captured.err

    renamed = App(Orders, After, NewAccounting, config=config, tokens=tokens)
    caplog.clear()
    await _operate(renamed, argparse.Namespace(action="list", limit=100))
    assert capsys.readouterr().err == ""
    async with TestApp(renamed) as test:
        assert await test.run_due_jobs() == 3
        new_job = await test.call("After.queue", {"note": payload})
        new_event = await test.call("Orders.place", {"number": 2, "note": payload})
        assert await test.run_due_jobs() == 2
    assert "Unregistered job" not in caplog.text
    assert set(deliveries) == {(identifier, payload) for identifier in (*old_jobs, new_job.json)}
    assert [(row["event_id"], row["listener"]) for row in await effects(settings)] == [
        (old_event, "reconciled"), (new_event.json, "reconciled"),
    ]
    async with open_db(settings) as db:
        jobs = JobStore(db)
        assert await jobs.list(dead=True) == []
        rows = await jobs.list()
        assert {row["name"] for row in rows} == {
            "Before.deliver", "After.deliver", "Event.Accounting.book", "Event.NewAccounting.reconcile",
        }
        assert {row["state"] for row in rows} == {"done"}


def test_refuses_invalid_or_ambiguous_aliases(database):
    with pytest.raises(StartupError, match="ASCII Unit.method"):
        job(aliases=("Event.Other.name",))
    with pytest.raises(StartupError, match="distinct"):
        listen(Placed, aliases=("Accounting.book", "Accounting.book"))
    with pytest.raises(StartupError, match="Before.deliver overlaps"):
        App(Before, After, config={"database": database})
    with pytest.raises(StartupError, match="Event.Accounting.book overlaps"):
        App(Orders, Accounting, NewAccounting, config={"database": database})


def test_guard_accepts_rename_aliases(tmp_path):
    (tmp_path / "app.py").write_text(
        "from vector2 import App, event, job, listen, unit\n"
        "@event\nclass Placed:\n    order_id: int\n"
        "@unit\nclass Orders:\n    publishes = (Placed,)\n"
        "    @job(aliases=('Before.place',))\n    async def place(self) -> None: ...\n"
        "    @listen(Placed, aliases=('Before.record',))\n"
        "    async def record(self, order: Placed) -> None: ...\n"
        "app = App(Orders)\n",
        encoding="utf-8",
    )
    codes = set()
    _contracts(tmp_path, codes)
    assert not codes
