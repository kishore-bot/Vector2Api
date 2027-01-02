# Background jobs

Work that runs after the answer: a mail, a report, a cleanup every night. A job is
an `async` method of a unit or a service with `@job`. It is stored in your
database, so a restart loses nothing.

```sh
vector2 install jobs
```

```toml
# vector.toml
[modules]
use = ["db", "sqlite", "jobs"]     # or "postgres", "mysql"

[db]
kind = "sqlite"
name = "shop.db"
```

```sh
vector2 migrate       # makes the tables of the jobs; again after an update
```

## Write one

```python
# app.py
from dataclasses import dataclass

from vector2 import App, command, query, unit
from vector2.jobs import job, job_id


@dataclass
class Placed:
    order: int
    job: str


@unit
class Orders:
    @job(retries=5, deadline="1m", concurrency=4)
    async def send_receipt(self, order: int, copy: bool = False) -> None:
        print("receipt", order, copy, job_id())

    @job(cron="0 2 * * *", timezone="Europe/Berlin")
    async def clean_up(self) -> None:
        print("clean up")

    @command(public=True)
    async def pay(self, order: int) -> Placed:
        return Placed(order, await self.send_receipt.later(order))


app = App(Orders)
```

| Call | What it does |
| --- | --- |
| `await self.send_receipt.later(7)` | Stores the job and gives its id. It runs soon, in any worker |
| `await self.send_receipt.options(after="10m").later(7)` | Not before 10 minutes (`"30s"`, `"2h"`, `"7d"`, at most 365 days) |
| `await self.send_receipt.options(key="receipt-7").later(7)` | While a job with this key waits, its id is given and none is added |
| `await self.send_receipt(7)` | No job: runs the method now, here |

`later` belongs to a `@command`. The job is stored **in the transaction of the
command**: when the command fails, there is no job, and when the data is there,
the job is there. In a `@query` it is refused.

The arguments are stored as JSON: plain values, dates, `UUID`, `Decimal`, enums
and dataclasses. A `Secret` is refused: read it inside the job. The input holds at
most 64 KiB, so pass the id of a large thing, not the thing.

## A job may run twice

A job runs **at least once**. When a worker dies in the middle, another one takes
the job again after its lease (60 s) has ended. So write it so that a second run does no
harm: `job_id()` is the same over all tries. Give it to the other side as its
idempotency key, or store it with what you did.

## When it fails

Every exception is a failed try. The next one comes after about 1, 2, 4, 8 …
seconds, at most 5 minutes, with a random part. After the last try the job is
**dead**: it stays 30 days, and nothing else happens until somebody looks:

```sh
vector2 jobs list                 # waiting, ready and running
vector2 jobs dead                 # with the class and text of the last error
vector2 jobs retry ID             # once more
vector2 jobs retry-all Orders.send_receipt
vector2 jobs drop ID
```

`list --json` and `dead --json` give one line of JSON for tools: `id`, `name`,
`state`, `tries`, `left`, `next` and the class of the last error, never its text
or the input. Vector Studio shows it in the tab Inspect, part Jobs.

Outside dev the last three need `--confirm` with the same id or name. No list shows
the arguments of a job, because they may be personal.

A database that is away and an app that stops cost no try, up to 20 times. An
input that no longer fits the method is dead at once.

## The options of `@job`

| Option | Default | Meaning |
| --- | --- | --- |
| `retries` | 3 | Tries after the first one, 0 to 20 |
| `deadline` | `"30s"` | The longest one try may take; then it counts as failed |
| `concurrency` | 1 | How many run at once, over all workers and machines, 1 to 64 |
| `priority` | 0 | Higher runs first, -100 to 100 |
| `allow` | none | The permission that the caller needs to ask for it |
| `aliases` | none | Old names, such as `("Orders.mail",)`, when you rename a method while jobs wait |

**`concurrency` is 1 unless you say more.** A job of 2 seconds with
`concurrency=1` does 30 in a minute, however many workers there are.

Tenants take turns: one tenant with a million jobs does not hold up the others. A
tenant may have 10,000 waiting jobs; then `later` answers 503.

## Who runs it

A job that takes `caller: Caller` gets the tenant and the user who asked for it.
Leave the caller and injected values out of `later`, and pass the others by name:
`await self.report.later(month=5)`. A schedule has no caller.

## On a schedule

`@job(every="5m")` or `@job(cron="0 2 * * *", timezone="Europe/Berlin")`: minute, hour,
day, month, weekday. Every parameter needs a default. With many workers each time
still runs once.

| Option | Default | Others |
| --- | --- | --- |
| `misfire`: times that were missed, because nothing ran | `"run_once"`: the last one | `"skip"`: the last one only within `grace` (`"60s"`, at least 1 s); `"catch_up"`: the last `max_catch_up` (10) |
| `overlap`: the run before is not finished | `"skip"`: no new one | `"queue"`: one waits; `"allow"`: runs beside it |

A time that the change to summer time skips does not run; one that comes twice
runs twice. For work at night choose an hour such as 4, or `timezone="UTC"`.

## Where jobs run

Every worker of `vector2 run` also runs jobs, 8 at once. For heavy work use
processes of their own:

```toml
[jobs]
workers = 0          # the web processes run none
```

```sh
vector2 jobs run --workers 16     # a process without a port, as many as you need
```

A stop waits for the running jobs; what does not end in time runs again later.

## Settings

```toml
[jobs]
database = ""           # another entry of the database; "" is [db]
workers = 8             # jobs at once in one process, 0 to 256
poll = "1s"             # the longest pause between two looks
lease = "60s"           # after a crash another worker takes the job after this time
retry_base = "1s"       # the first pause; it doubles
retry_max = "5m"
keep = "7d"             # finished jobs
keep_dead = "30d"
max_input = 65536       # bytes of the arguments of one job
max_waiting = 10000     # waiting jobs of one tenant
```

## Test it

In a test no job runs on its own. You say when. The module `testing` must be in
use, and the database must be one for tests, such as `name = "shop_test.db"`
([testing](testing.md)):

```python
from app import Orders, app
from vector2.testing import Client


async def test_receipt():
    async with Client(app) as client:
        await client.call(Orders.pay, 7)
        assert [one.name for one in await client.sent.jobs()] == ["Orders.send_receipt"]
        runs = await client.run_jobs()
        assert len(runs) == 1
```

More in [testing](testing.md#jobs). Pytest runs an `async` test with the package
`pytest-asyncio` and `asyncio_mode = "auto"`.

## Which one do I need?

| You want | Use |
| --- | --- |
| One thing later, sure to happen | `@job` |
| Thousands of the same, and one thing when all have ended | [Batches](batches.md) |
| Several steps that are undone when a later one fails | [Sagas](sagas.md) |
| To tell other features that something happened | [Stored events](events.md) |
| To give values from one module to another while the app runs | [Flow](flow.md) |
