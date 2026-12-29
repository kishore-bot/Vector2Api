"""What a batch tells: how far it is, and what `then` gets when all have ended."""

from dataclasses import dataclass

from vector2 import _loop
from vector2._engine import module_ask
from vector2.jobs._later import writing


@dataclass(frozen=True, slots=True)
class BatchFailure:
    job: str
    """The id of the job, as `job_id()` said it there."""
    item: int
    """Its place in the list that was given, from 0."""
    error: str
    """The class of its last error."""


@dataclass(frozen=True, slots=True)
class BatchEnd:
    """The parameter of the `then` job of a batch."""

    batch: str
    total: int
    done: int
    dead: int
    dropped: int
    """Jobs that did not run because the batch was cancelled."""
    cancelled: bool
    failed: list[BatchFailure]
    """Up to 100 of the dead ones."""


@dataclass(frozen=True, slots=True)
class BatchProgress:
    total: int
    done: int
    dead: int
    dropped: int
    state: str
    """ "running", "cancelling" or "ended" """
    cancelled: bool


async def batch_progress(batch: str) -> BatchProgress:
    """How far a batch is. Only for the tenant and user who made it; others hear
    `E_NOT_FOUND`."""
    total, done, dead, dropped, state, cancelled = await module_ask(
        "jobs.batch_progress/1", (batch, _loop.asker.get()), None, ""
    )
    return BatchProgress(total, done, dead, dropped, state, cancelled)


async def cancel_batch(batch: str) -> None:
    """Drops the jobs of the batch that wait; those that run end by themselves and
    get no new try. `then` still runs, with `cancelled` set. Only for the tenant
    and user who made it."""
    transaction = await writing("cancel_batch")
    await module_ask("jobs.batch_cancel/1", (batch, _loop.asker.get(), transaction), None, "")
