"""Chunked batch and ETL runs. Each chunk is written and checkpointed together.

    run_id = await start_batch(db, tenant, "import-orders", total=10_000)
    progress = await run_batch(db, tenant, run_id, read=read_orders, write=save_orders, chunk=500)

`read(after, size)` returns up to `size` items as (key, value) pairs in strictly
increasing key order, with keys after `after` (None at the start). `write` gets
one chunk and runs in the same transaction as its checkpoint. So a crash leaves
either the whole chunk and its checkpoint or neither. A restart reads from the
last checkpoint. A lease keeps two workers off the same run.
"""

from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from typing import Any
from uuid import uuid4

from vector2.background.locks import LeaseLost, LeaseStore
from vector2.background.schema import BATCH_RUNS
from vector2.core.errors import Invalid, NotFound

MAX_CHUNK = 1000
Item = tuple[str, Any]
Reader = Callable[[str | None, int], Awaitable[Sequence[Item]]]
Writer = Callable[[list[Item]], Awaitable[None]]


@dataclass(frozen=True, slots=True)
class Progress:
    run_id: str
    name: str
    state: str
    processed: int
    cursor: str | None
    total: int | None


def _check_chunk(items: Sequence[Item], after: str | None, size: int) -> list[Item]:
    if len(items) > size:
        raise Invalid(f"the reader returned {len(items)} items for a chunk of {size}")
    previous = after
    for key, _ in items:
        if type(key) is not str or (previous is not None and key <= previous):
            raise Invalid("the reader must return string keys in strictly increasing order after the cursor")
        previous = key
    return list(items)


async def start_batch(db, tenant: str, name: str, *, total: int | None = None) -> str:
    """Record a new run in state `running` with no checkpoint yet."""
    if type(name) is not str or not 1 <= len(name) <= 128:
        raise Invalid("a batch name must be text of 1 to 128 characters")
    if total is not None and (type(total) is not int or total < 0):
        raise Invalid("total must be a whole number of 0 or more")
    run_id = str(uuid4())
    await db._run(
        f"INSERT INTO {BATCH_RUNS} (id, tenant, name, state, total) VALUES ($1, $2, $3, 'running', $4)",
        [run_id, tenant, name, total], internal=True,
    )
    return run_id


async def run_batch(db, tenant: str, run_id: str, *, read: Reader, write: Writer, chunk: int = 100,
                    holder: str | None = None, seconds: float = 30.0) -> Progress:
    """Process chunks until the reader is empty. Returns the progress.

    Returns the current progress without work when the run is done or another
    worker holds it. Raises LeaseLost if the lease expires mid-run."""
    if type(chunk) is not int or not 1 <= chunk <= MAX_CHUNK:
        raise Invalid(f"chunk must be a whole number from 1 to {MAX_CHUNK}")
    leases = LeaseStore(db)
    lease = await leases.acquire(tenant, f"batch:{run_id}", holder=holder, seconds=seconds)
    if lease is None:
        return await batch_status(db, tenant, run_id)
    try:
        progress = await batch_status(db, tenant, run_id)
        while progress.state == "running":
            if not await leases.renew(lease, seconds=seconds):
                raise LeaseLost("the batch lease was lost, another worker can take over")
            items = _check_chunk(await read(progress.cursor, chunk), progress.cursor, chunk)
            if not items:
                await _finish(db, run_id)
                return await batch_status(db, tenant, run_id)
            async with db.transaction():
                await write(items)
                await db._run(
                    f"UPDATE {BATCH_RUNS} SET cursor = $2, processed = processed + $3, updated = clock_timestamp() "
                    "WHERE id = $1",
                    [run_id, items[-1][0], len(items)], internal=True,
                )
            if len(items) < chunk:
                await _finish(db, run_id)
            progress = await batch_status(db, tenant, run_id)
        return progress
    finally:
        await leases.release(lease)


async def batch_status(db, tenant: str, run_id: str) -> Progress:
    rows, _ = await db._run(
        f"SELECT id, name, state, processed, cursor, total FROM {BATCH_RUNS} WHERE id = $1 AND tenant = $2",
        [run_id, tenant], internal=True,
    )
    if not rows:
        raise NotFound(f"no batch run {run_id} in this tenant")
    row = rows[0]
    return Progress(row["id"], row["name"], row["state"], row["processed"], row["cursor"], row["total"])


async def _finish(db, run_id: str) -> None:
    await db._run(
        f"UPDATE {BATCH_RUNS} SET state = 'done', updated = clock_timestamp() WHERE id = $1",
        [run_id], internal=True,
    )
