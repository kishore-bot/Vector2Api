"""Schedule policies: misfire, overlap and jitter. Pure checks, plus one count on real PostgreSQL."""

from datetime import UTC, datetime, timedelta

import pytest

from vector2.background.schedule_policy import SchedulePolicy, active_runs, decide_overlap, due_runs, jitter
from vector2.background.schema import install
from vector2.config.settings import Config
from vector2.core.errors import Invalid
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.jobs.schedule import Schedule
from vector2.jobs.store import JobStore

START = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)
HOURLY = Schedule(every="1h")


def _at(minutes):
    return START + timedelta(minutes=minutes)


def test_run_once_runs_only_the_latest_missed_slot():
    # Hourly slots at 01:00, 02:00 and 03:00 were missed. The worker wakes at 03:30.
    result = due_runs(HOURLY, START, _at(210), SchedulePolicy(misfire="run_once"))
    assert result.runs == [_at(180)]
    assert result.cursor == _at(180)


def test_catch_up_runs_the_most_recent_slots_oldest_first_and_is_bounded():
    result = due_runs(HOURLY, START, _at(5 * 60 + 30), SchedulePolicy(misfire="catch_up", max_catch_up=3))
    assert result.runs == [_at(180), _at(240), _at(300)]


def test_skip_drops_a_late_slot_and_keeps_one_inside_the_grace_period():
    late = due_runs(HOURLY, START, _at(210), SchedulePolicy(misfire="skip", grace_seconds=60))
    assert late.runs == []
    assert late.cursor == _at(180)
    on_time = due_runs(HOURLY, START, _at(120) + timedelta(seconds=30), SchedulePolicy(misfire="skip", grace_seconds=60))
    assert on_time.runs == [_at(120)]


def test_nothing_due_before_the_next_slot():
    result = due_runs(HOURLY, _at(60), _at(90), SchedulePolicy())
    assert result.runs == []
    assert result.cursor == _at(60)


def test_long_outage_scan_is_bounded_and_the_cursor_continues_from_it():
    # Every second for two days is far more than the scan limit. A call that stops
    # early runs nothing and moves the cursor, so the policy is applied only once.
    every_second = Schedule(every="1s")
    far_back = START - timedelta(days=2)
    scanned_to = far_back + timedelta(seconds=10_000)
    result = due_runs(every_second, far_back, START, SchedulePolicy(misfire="run_once"))
    assert result.runs == []
    assert result.cursor == scanned_to


def test_the_policy_applies_on_the_call_that_reaches_now():
    every_second = Schedule(every="1s")
    cursor = START - timedelta(seconds=25_000)
    cursor_after_first_call = cursor
    while True:
        result = due_runs(every_second, cursor_after_first_call, START, SchedulePolicy(misfire="catch_up", max_catch_up=3))
        if result.runs:
            break
        cursor_after_first_call = result.cursor
    assert result.runs == [START - timedelta(seconds=2), START - timedelta(seconds=1), START]
    assert result.cursor == START


def test_naive_datetimes_are_refused():
    with pytest.raises(Invalid):
        due_runs(HOURLY, datetime(2026, 1, 1), START, SchedulePolicy())


@pytest.mark.parametrize(("policy", "active", "decision"), [
    (SchedulePolicy(overlap="allow"), 5, "run"),
    (SchedulePolicy(overlap="skip"), 0, "run"),
    (SchedulePolicy(overlap="skip"), 1, "skip"),
    (SchedulePolicy(overlap="queue"), 0, "run"),
    (SchedulePolicy(overlap="queue"), 1, "queue"),
    (SchedulePolicy(overlap="queue"), 2, "skip"),
])
def test_overlap_decisions(policy, active, decision):
    assert decide_overlap(policy, active) == decision


def test_jitter_stays_inside_its_window():
    policy = SchedulePolicy(jitter_seconds=30)
    assert jitter(policy, rng=lambda: 0.0) == 0.0
    assert 0 <= jitter(policy, rng=lambda: 0.5) < 30
    assert jitter(policy, rng=lambda: 2.0) < 30
    assert jitter(SchedulePolicy(), rng=lambda: 0.9) == 0.0


@pytest.mark.parametrize("bad", [
    {"misfire": "later"}, {"overlap": "always"}, {"max_catch_up": 0}, {"jitter_seconds": -1},
])
def test_bad_policies_are_refused(bad):
    with pytest.raises(Invalid):
        SchedulePolicy(**bad)


async def test_active_runs_counts_only_unfinished_runs_of_one_schedule(database):
    async with open_db(Config({"database": database}).database) as db:
        for sql in (KEYS_TABLE, *JOB_DDL):
            await db._run(sql, [])
        await install(db)
        store = JobStore(db)

        def hourly(now):
            return now + timedelta(hours=1)

        assert await active_runs(db, "nightly") == 0
        await store.scheduled("nightly_job", "v1", "{}", retries=0, priority=0,
                              schedule_key="nightly", next_after=hourly)
        await store.scheduled("nightly_job", "v1", "{}", retries=0, priority=0,
                              schedule_key="nightly", next_after=hourly, offset=3601)
        assert await active_runs(db, "nightly") == 1
        assert await active_runs(db, "other") == 0
