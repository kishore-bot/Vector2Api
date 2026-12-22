"""Rolling changes to ordinary jobs and event listener payloads on PostgreSQL."""

import pytest

from vector2 import App, command, event, job, job_id, listen, publish, unit
from vector2.data.db import open_db
from vector2.jobs.store import JobStore
from vector2.testing import TestApp

from test_jobs import seed


def _version(database, *, added_field):
    received = []

    def record(note, extra):
        received.append((job_id(), note, extra))

    if added_field:
        @event
        class Change:
            note: str
            extra: int = 0
    else:
        @event
        class Change:
            note: str

    @unit
    class Work:
        publishes = (Change,)

        if added_field:
            @job(retries=0)
            async def execute(self, note: str, extra: int = 0) -> None:
                record(note, extra)

            @command(public=True)
            async def enqueue(self) -> str:
                return await self.execute.later("queued", extra=17)
        else:
            @job(retries=0)
            async def execute(self, note: str) -> None:
                record(note, None)

            @command(public=True)
            async def enqueue(self) -> str:
                return await self.execute.later("queued")

        @command(public=True)
        async def send(self) -> str:
            change = Change("queued", extra=17) if added_field else Change("queued")
            return await publish(change)

        @listen(Change, retries=0)
        async def receive(self, change: Change) -> None:
            record(change.note, getattr(change, "extra", None))

    return App(Work, config={"database": database}), received


async def _enqueue(app, kind, store):
    operation = "Work.enqueue" if kind == "job" else "Work.send"
    async with TestApp(app) as test:
        reply = await test.call(operation)
        assert reply.status == 200
    row, = await store.list()
    assert row["state"] == "pending"
    return row["id"], row["name"]


@pytest.mark.parametrize("kind", ["job", "event"])
async def test_new_worker_accepts_old_payload_with_default(database, kind):
    settings = await seed(database)
    old, _ = _version(database, added_field=False)
    new, received = _version(database, added_field=True)
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier, name = await _enqueue(old, kind, store)
        assert old._graph.jobs[name].schema != new._graph.jobs[name].schema
        async with new.serve_jobs(manual=True, persist_pulse=False) as runner:
            assert await runner.run_due() == 1
        done, = await store.list()
        assert (done["id"], done["state"]) == (identifier, "done")
        assert await store.list(dead=True) == []
    assert received == [(identifier, "queued", 0)]


@pytest.mark.parametrize("kind", ["job", "event"])
async def test_old_worker_defers_payload_with_unknown_field(database, kind):
    settings = await seed(database)
    old, observed_by_old = _version(database, added_field=False)
    new, observed_by_new = _version(database, added_field=True)
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier, name = await _enqueue(new, kind, store)
        assert old._graph.jobs[name].schema != new._graph.jobs[name].schema
        async with old.serve_jobs(manual=True, persist_pulse=False) as runner:
            assert await runner.run_due(max_jobs=1) == 1
        row, = await store.list()
        assert (row["id"], row["state"], row["attempt"]) == (identifier, "pending", 1)
        assert row["error_code"] == "E_JOB_SCHEMA_MISMATCH"
        assert observed_by_old == []
        async with new.serve_jobs(manual=True, persist_pulse=False) as runner:
            runner.advance_clock(2)
            assert await runner.run_due() == 1
        done, = await store.list()
        assert (done["id"], done["state"]) == (identifier, "done")
        assert await store.list(dead=True) == []
    assert observed_by_new == [(identifier, "queued", 17)]


@pytest.mark.parametrize("kind", ["job", "event"])
async def test_retry_dead_letter_after_optional_field_rollout(database, kind):
    settings = await seed(database)
    old, _ = _version(database, added_field=False)
    new, received = _version(database, added_field=True)
    async with open_db(settings) as db:
        store = JobStore(db)
        identifier, name = await _enqueue(old, kind, store)
        assert old._graph.jobs[name].schema != new._graph.jobs[name].schema
        # Reproduce a dead letter from a worker that still gates on the hash.
        first = await store.claim([name], 10)
        assert await store.defer_mismatch(first)
        expired = await store.claim([name], 10, offset=901)
        assert await store.defer_mismatch(expired)
        dead, = await store.list(dead=True)
        assert (dead["id"], dead["error_code"]) == (identifier, "E_JOB_SCHEMA_MISMATCH")
        assert await store.retry(identifier)
        async with new.serve_jobs(manual=True, persist_pulse=False) as runner:
            assert await runner.run_due() == 1
        done, = await store.list()
        assert (done["id"], done["state"]) == (identifier, "done")
        assert await store.list(dead=True) == []
    assert received == [(identifier, "queued", 0)]
