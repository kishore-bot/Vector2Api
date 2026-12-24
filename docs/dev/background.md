# ⏱️ Background

Work that should not block a request runs in the background. Jobs are stored in PostgreSQL, so they survive a restart.

## 🛠️ Jobs

Declare a job on a unit with `@job`:

```python
from vector2 import Db, job, unit


@unit
class Orders:
    db: Db

    @job(retries=3, deadline="30s", concurrency=4)
    async def send_receipt(self, order_id: str) -> None:
        ...
```

Enqueue it from a request or another job. `later` checks the arguments and returns a stable job ID:

```python
job_id = await self.send_receipt.later(order_id)
later_id = await self.send_receipt.later(order_id, after="10m")
```

Inside a running job, `job_id()` (from `vector2`) gives the same ID, also across retries.

### Recover a job after a worker exits

Run the repository's [worker recovery scenario](../../tests/test_job_processes.py)
against disposable PostgreSQL.

```sh
VECTOR_TEST_PG=/usr/bin python -m pytest tests/test_job_processes.py -k interrupted_worker
```

It queues a job with one retry and stops a worker after it stages a database
write. The write is absent after the lease expires. A replacement worker
claims the same job ID and commits exactly one effect. Keep an ID for any
external effect too, so an upstream service can deduplicate a retried call.

`@job` options (`python/vector2/jobs/api.py`):

| Option | Default | Meaning |
| --- | --- | --- |
| `retries` | `3` | Attempts after the first failure (0 to 20). |
| `deadline` | `"30s"` | Longest run of one attempt. |
| `concurrency` | `1` | Runs at the same time (1 to 64). |
| `priority` | `0` | Higher runs first. |
| `every` | none | Repeat every N seconds, or `"5m"` style. |
| `cron` | none | Cron schedule, for example `"30 1 * * *"`. |
| `timezone` | `"UTC"` | Time zone for `cron`. |
| `allow` | none | Permission the caller needs to enqueue it. |
| `aliases` | `()` | Other names for the job. |

Run the workers:

```sh
vector jobs run --workers 2
vector jobs list                  # status, no payloads
vector jobs dead                  # dead letters, no payloads
vector jobs retry <ID>            # requeue one dead job
vector jobs retry-all <NAME>      # requeue dead letters of one job name
vector jobs drop <ID>             # remove one job with no active lease
```

In `uat` and `release`, add `--confirm` with the job ID or name.

> [!WARNING]
> Jobs need PostgreSQL. `@job` is a durable PostgreSQL queue.

## 🗓️ Schedules

Cron and interval runs are jobs with a schedule. `SchedulePolicy` (`python/vector2/background/schedule_policy.py`) defines the overlap and catch-up rules. In this version the `@job` decorator does not take a policy argument; its options are the ones in the table above. The policy fields are:

| Field | Default | Values |
| --- | --- | --- |
| `misfire` | `"run_once"` | How to treat runs that were missed. |
| `overlap` | `"skip"` | What to do when the last run is still active. |
| `grace_seconds` | `60` | How late a run may still start. |
| `max_catch_up` | `10` | Most missed runs to catch up. |
| `jitter_seconds` | `0` | Random delay, up to 3600 seconds. |

```python
@job(cron="0 2 * * *", timezone="Europe/Berlin")
async def nightly_cleanup(self) -> None:
    ...
```

## 🔁 Sagas

A saga is a list of steps. Each step can have an **undo**. When a step fails, the finished steps are undone in reverse order (`python/vector2/background/sagas.py`).

```python
from vector2 import Db
from vector2.background.sagas import Saga, Step

checkout = Saga("checkout", [
    Step("reserve", reserve_stock, undo=release_stock),
    Step("charge", charge_card, undo=refund_card, timeout=20),
    Step("ship", create_shipment),
])

run_id = await checkout.start(db, tenant, {"order": 7})
state = await checkout.resume(db, tenant, run_id)
```

Steps need unique names. The state is in the database, so a crash leaves the run there. `resume` continues it.

## 📤 Outgoing webhooks

Send events to other systems. Each delivery is signed (`python/vector2/background/webhooks_out.py`).

```python
from vector2.background.webhooks_out import publish, subscribe

subscription = await subscribe(db, tenant, "order.created", "https://partner.example.com/hooks",
                               "a-long-shared-secret", vault=vault)
count = await publish(db, job_store, tenant, "order.created", {"order": 7})
```

- The secret is stored in the vault. Pass a `Secret` or text.
- Each request has a `Vector-Signature` header. The receiver checks it with `verify(secret, header, body, now=...)`.
- Failed deliveries are retried with backoff.
- The URL is checked before the first send (`_check_url` in the same module).

## 📨 Events and brokers

- **Events:** `@event` marks a dataclass as an event. `publish` sends it on the app's event bus. `@listen` subscribes to it (`python/vector2/events/api.py`).
- **Brokers:** `vector2.background.brokers` has `MemoryBroker` (in-process), `RedisStreams` (extra `brokers-redis`), `KafkaBroker`, `RabbitBroker` and `NatsBroker`. `BrokerRelay` connects the event bus to a broker.

> [!WARNING]
> The `pyproject.toml` declares only the `brokers-redis` extra. The Kafka, RabbitMQ and NATS adapters need their client libraries installed by you. There is no extra for them yet.

Brokers are configured in code. There is no `[brokers]` settings class yet.

## 🧮 Batch runs

`vector2.background.batch_etl` processes a large table in chunks, with progress:

```python
from vector2.background import batch_etl

run = await batch_etl.start_batch(db, tenant, "reindex-orders", total=10_000)
await batch_etl.run_batch(db, tenant, run, read=read_chunk, write=write_chunk, chunk=100)
progress = await batch_etl.batch_status(db, tenant, run)
```

## 🔒 Leases

`LeaseStore` (`python/vector2/background/locks.py`) gives one holder at a time a named lease with a time limit. A holder that loses its lease gets `LeaseLost`.
