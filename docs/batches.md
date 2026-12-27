# Batches

Many jobs of one method, stored at once, and one job that runs when all of them
have ended. Batches are part of the module `jobs`.

```python
from vector2.jobs import BatchEnd, batch_progress, cancel_batch, job

@unit
class Payroll:
    @job(retries=5, concurrency=8)
    async def pay(self, person: str, month: str) -> None: ...

    @job
    async def done(self, result: BatchEnd) -> None: ...

    @command
    async def run(self, month: str) -> str:
        items = [(person, month) for person in await self.people()]
        return await self.pay.batch(items, then=self.done, key=month)
```

- Each item is a tuple of the arguments of the job. A batch holds up to 10000.
  All are stored with the data of the command, or none. The rows go to the
  database in blocks of up to 500 in that transaction; a cancel removes the
  waiting jobs in blocks too.
- The whole batch must fit in `[jobs] max_waiting` (10000 by default) with what
  the tenant already has waiting.
- `key`: while a batch of this tenant and method with this key runs, its id is
  given and nothing is added.
- `options(after="10m").batch(...)` delays every job. An empty list ends at once.
- `then` is a job with one parameter of the type `BatchEnd`: the batch id, total,
  done, dead, dropped, whether it was cancelled, and up to 100 failures (job id,
  place in the list, class of the error). It is added once, in the transaction
  that ends the batch. As every job it runs at least once.
- A job that is run again by hand after it was dead stays counted as dead.

## Progress and cancel

```python
progress = await batch_progress(batch)   # BatchProgress
await cancel_batch(batch)
```

Both are only for the tenant and user who made the batch. Others get
`E_NOT_FOUND`. A cancel drops the jobs that wait. Those that run end by
themselves and get no new try. `then` still runs, with `cancelled` set.

## Stored

`v2_job_batches` has one row for each batch, `v2_job_members` one row for each of
its jobs. A job changes only its own member row, in the transaction of its end,
so no row is written by every job. The numbers are counted from the members by an
index. Run `vector2 migrate` once after an update to get the tables. An ended
batch is removed after `[jobs] keep`.
