"""Batch runs on real PostgreSQL: checkpoints per chunk, restart without duplicates."""

import pytest

from vector2.background.batch_etl import run_batch, start_batch, batch_status
from vector2.background.locks import LeaseStore
from vector2.background.schema import install
from vector2.config.settings import Config
from vector2.core.errors import Invalid, NotFound
from vector2.data.db import open_db

KEYS = [f"{number:04d}" for number in range(25)]


def _reader(keys):
    async def read(after, size):
        picked = [key for key in keys if after is None or key > after][:size]
        return [(key, {"n": int(key)}) for key in picked]

    return read


def _writer(db, *, fail_on=None):
    async def write(items):
        for key, _ in items:
            if key == fail_on:
                raise RuntimeError("disk full")
            await db._run("INSERT INTO etl_rows (k) VALUES ($1)", [key])

    return write


async def _table(db):
    await db._run("CREATE TABLE etl_rows (k text PRIMARY KEY)", [])


async def test_chunks_checkpoint_and_finish(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        await _table(db)
        run_id = await start_batch(db, "t1", "import", total=len(KEYS))
        progress = await run_batch(db, "t1", run_id, read=_reader(KEYS), write=_writer(db), chunk=10)
        rows, _ = await db._run("SELECT count(*) AS n FROM etl_rows", [])
    assert progress.state == "done"
    assert progress.processed == 25
    assert progress.cursor == "0024"
    assert rows[0]["n"] == 25


async def test_restart_after_a_failed_chunk_loses_nothing_and_repeats_nothing(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        await _table(db)
        run_id = await start_batch(db, "t1", "import")
        with pytest.raises(RuntimeError):
            await run_batch(db, "t1", run_id, read=_reader(KEYS), write=_writer(db, fail_on="0015"), chunk=10)
        midway = await batch_status(db, "t1", run_id)
        assert midway.state == "running"
        assert midway.processed == 10
        assert midway.cursor == "0009"
        progress = await run_batch(db, "t1", run_id, read=_reader(KEYS), write=_writer(db), chunk=10)
        rows, _ = await db._run("SELECT count(*) AS n, count(DISTINCT k) AS distinct_n FROM etl_rows", [])
    assert progress.state == "done"
    assert progress.processed == 25
    assert rows[0] == {"n": 25, "distinct_n": 25}


async def test_a_reader_that_is_out_of_order_is_refused(database):
    async def backwards(after, size):
        return [("0002", {}), ("0001", {})]

    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        await _table(db)
        run_id = await start_batch(db, "t1", "import")
        with pytest.raises(Invalid):
            await run_batch(db, "t1", run_id, read=backwards, write=_writer(db), chunk=10)


async def test_a_run_held_by_another_worker_is_left_alone(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        await _table(db)
        run_id = await start_batch(db, "t1", "import")
        await LeaseStore(db).acquire("t1", f"batch:{run_id}", holder="other", seconds=60)
        progress = await run_batch(db, "t1", run_id, read=_reader(KEYS), write=_writer(db), chunk=10)
        rows, _ = await db._run("SELECT count(*) AS n FROM etl_rows", [])
    assert progress.processed == 0
    assert rows[0]["n"] == 0


async def test_runs_are_tenant_scoped_and_chunk_size_is_bounded(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        await _table(db)
        run_id = await start_batch(db, "t1", "import")
        with pytest.raises(NotFound):
            await batch_status(db, "t2", run_id)
        with pytest.raises(Invalid):
            await run_batch(db, "t1", run_id, read=_reader(KEYS), write=_writer(db), chunk=0)
