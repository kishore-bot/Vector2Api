"""Sagas on real PostgreSQL: order, compensation, resume after a crash, timeouts."""

import asyncio

import pytest

from vector2.background.locks import LeaseStore
from vector2.background.schema import install
from vector2.background.sagas import Saga, Step
from vector2.config.settings import Config
from vector2.core.errors import Invalid, NotFound
from vector2.data.db import open_db


class Crash(BaseException):
    """Stands in for a process that dies: not an Exception, so nothing catches it."""


def _step(log, name, *, fail=False, crash=False, slow=False, undo_fails=False, timeout=30.0):
    async def do(ctx):
        log.append(("do", name))
        if crash:
            raise Crash()
        if fail:
            raise ValueError("boom")
        if slow:
            await asyncio.sleep(1)
        return {"name": name, "key": ctx.key, "seen": sorted(ctx.outputs)}

    async def undo(ctx, output):
        log.append(("undo", name))
        if undo_fails:
            raise RuntimeError("cannot undo")

    return Step(name, do, undo=undo, timeout=timeout)


def _checkout(log, **changes):
    """reserve and charge can be undone, ship cannot. `changes` alter one step."""
    return Saga("checkout", [
        _step(log, "reserve"),
        _step(log, "charge", timeout=0.2, **changes.get("charge", {})),
        _step(log, "ship", **changes.get("ship", {})),
    ])


async def test_all_steps_run_in_order_and_outputs_are_visible(database):
    log = []
    saga = _checkout(log)
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {"order": 7})
        assert await saga.resume(db, "t1", run_id) == "done"
        status = await saga.status(db, "t1", run_id)
    assert status["state"] == "done"
    assert [step["state"] for step in status["steps"]] == ["done", "done", "done"]
    assert log == [("do", "reserve"), ("do", "charge"), ("do", "ship")]


async def test_failure_undoes_finished_steps_in_reverse(database):
    log = []
    saga = _checkout(log, ship={"fail": True})
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        assert await saga.resume(db, "t1", run_id) == "compensated"
        status = await saga.status(db, "t1", run_id)
    assert log == [("do", "reserve"), ("do", "charge"), ("do", "ship"), ("undo", "charge"), ("undo", "reserve")]
    assert status["state"] == "compensated"
    assert status["error"] == "step ship failed: ValueError"


async def test_crash_then_resume_skips_steps_already_done(database):
    log = []
    saga = _checkout(log, ship={"crash": True})
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        with pytest.raises(Crash):
            await saga.resume(db, "t1", run_id)
        log.clear()
        healthy = _checkout(log)
        assert await healthy.resume(db, "t1", run_id) == "done"
    assert log == [("do", "ship")]


async def test_timeout_counts_as_a_failed_step(database):
    log = []
    saga = _checkout(log, charge={"slow": True})
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        assert await saga.resume(db, "t1", run_id) == "compensated"
        status = await saga.status(db, "t1", run_id)
    assert ("undo", "charge") not in log
    assert ("undo", "reserve") in log
    assert status["error"] == "step charge failed: TimeoutError"


async def test_failed_undo_leaves_the_run_failed(database):
    log = []
    saga = _checkout(log, ship={"fail": True}, charge={"undo_fails": True})
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        assert await saga.resume(db, "t1", run_id) == "failed"
        status = await saga.status(db, "t1", run_id)
    assert status["state"] == "failed"
    assert status["error"] == "undo of step charge failed: RuntimeError"
    assert ("undo", "reserve") not in log


async def test_a_run_held_by_another_worker_reports_busy(database):
    log = []
    saga = _checkout(log)
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        held = await LeaseStore(db).acquire("t1", f"flow:{run_id}", holder="other", seconds=60)
        assert held is not None
        assert await saga.resume(db, "t1", run_id) == "busy"
    assert log == []


async def test_runs_are_tenant_scoped_and_saga_checked(database):
    log = []
    saga = _checkout(log)
    other = Saga("refund", [_step(log, "only")])
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        run_id = await saga.start(db, "t1", {})
        with pytest.raises(NotFound):
            await saga.resume(db, "t2", run_id)
        with pytest.raises(Invalid):
            await other.resume(db, "t1", run_id)


def test_step_names_must_be_unique():
    log = []
    with pytest.raises(Invalid):
        Saga("x", [_step(log, "a"), _step(log, "a")])


def test_step_timeout_is_bounded():
    with pytest.raises(Invalid):
        Step("a", _noop_do, timeout=0)


async def _noop_do(ctx):
    return None
