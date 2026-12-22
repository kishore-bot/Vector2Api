"""Policies for schedule runs: what to do with missed slots, overlapping runs and jitter.

These are pure functions plus one count query. They do not change
`JobStore.scheduled`, which keeps its run-once behavior. An app that wants a
policy calls `due_runs`, `decide_overlap` and `jitter`, then enqueues the runs.

Misfire (slots that were due while the worker was down or busy):
  skip      run the last missed slot only if it is within `grace_seconds`
  run_once  run the last missed slot once, however late
  catch_up  run up to `max_catch_up` of the most recent missed slots, oldest first

Overlap (a run of this schedule is still pending or running):
  allow     always run
  skip      run only when nothing is active
  queue     run when nothing is active; when one is active, wait once; more than
            one active skips the slot, so the waiting line never grows
"""

import random
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime

from vector2.core.errors import Invalid
from vector2.data.migrate.catalog import JOBS

MISFIRE = ("skip", "run_once", "catch_up")
OVERLAP = ("allow", "skip", "queue")
MAX_SCAN = 10_000
MAX_CATCH_UP = 1000


@dataclass(frozen=True, slots=True)
class SchedulePolicy:
    misfire: str = "run_once"
    overlap: str = "skip"
    grace_seconds: float = 60.0
    max_catch_up: int = 10
    jitter_seconds: float = 0.0

    def __post_init__(self):
        if self.misfire not in MISFIRE:
            raise Invalid(f"misfire must be one of {', '.join(MISFIRE)}")
        if self.overlap not in OVERLAP:
            raise Invalid(f"overlap must be one of {', '.join(OVERLAP)}")
        if not 0 <= self.grace_seconds <= 86400:
            raise Invalid("grace_seconds must be between 0 and 86400")
        if type(self.max_catch_up) is not int or not 1 <= self.max_catch_up <= MAX_CATCH_UP:
            raise Invalid(f"max_catch_up must be a whole number from 1 to {MAX_CATCH_UP}")
        if not 0 <= self.jitter_seconds <= 3600:
            raise Invalid("jitter_seconds must be between 0 and 3600")


@dataclass(frozen=True, slots=True)
class DueRuns:
    """`runs` are the slots to start now, oldest first. Store `cursor` as the next scan point."""

    runs: list[datetime]
    cursor: datetime


def due_runs(schedule, cursor: datetime, now: datetime, policy: SchedulePolicy) -> DueRuns:
    """Slots after `cursor` that are not later than `now`, shaped by the misfire policy.

    The scan is bounded by MAX_SCAN slots. When it stops early, `cursor` is the
    last slot scanned, so the next call continues from there."""
    if cursor.utcoffset() is None or now.utcoffset() is None:
        raise Invalid("cursor and now must be timezone-aware datetimes")
    keep = policy.max_catch_up if policy.misfire == "catch_up" else 1
    recent: deque[datetime] = deque(maxlen=keep)
    last = cursor
    for _ in range(MAX_SCAN):
        slot = schedule.next_after(last)
        if slot > now:
            break
        recent.append(slot)
        last = slot
    else:
        # The scan used up MAX_SCAN slots. If more are still due, move the cursor and
        # run nothing yet, so the policy applies once, on the call that reaches now.
        if schedule.next_after(last) <= now:
            return DueRuns([], last)
    runs = list(recent)
    if policy.misfire == "skip":
        runs = [slot for slot in runs[-1:] if (now - slot).total_seconds() <= policy.grace_seconds]
    elif policy.misfire == "run_once":
        runs = runs[-1:]
    return DueRuns(runs, last)


def decide_overlap(policy: SchedulePolicy, active: int) -> str:
    """Return "run", "queue" or "skip" for a slot, given the active runs of its schedule."""
    if active < 0:
        raise Invalid("active must be 0 or more")
    if policy.overlap == "allow" or active == 0:
        return "run"
    if policy.overlap == "skip":
        return "skip"
    return "queue" if active == 1 else "skip"


def jitter(policy: SchedulePolicy, rng: Callable[[], float] = random.random) -> float:
    """Seconds to add to a run's due time. Always 0 <= result < jitter_seconds."""
    fraction = min(max(rng(), 0.0), 0.999999)
    return policy.jitter_seconds * fraction


async def active_runs(db, schedule_key: str) -> int:
    """Count pending and running jobs created by this schedule key."""
    rows, _ = await db._run(
        f"SELECT count(*) AS n FROM public.{JOBS} WHERE schedule_key = $1 AND state IN ('pending', 'running')",
        [schedule_key], internal=True,
    )
    return rows[0]["n"]
