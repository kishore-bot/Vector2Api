# 08 Automatic ORM

Rust engine, Python model declarations. Phases P17 to P23, with parts in P25 and P26. Thread and cancel rules: [05-engine.md](05-engine.md).

## Layers

```
Model classes -> plan and SQL text (Python, once per model) -> PyO3
      -> Rust: binder -> pool -> PostgreSQL -> reader -> objects
```

| Module | Job | Phase |
| --- | --- | --- |
| `v2-db` | PostgreSQL driver (`tokio-postgres`), own pool, statement cache, binding | P17, built |
| `v2-python::database` | Calls from asyncio to the database thread, rows to objects | P18, built |
| `data/model.py` | Classes to tables, names, rules | P18, built |
| `data/select.py` | Conditions and queries, a typed tree without SQL from users | P18, built |
| `data/schema.py` | `CREATE TABLE` from models | P18, built |
| `data/db.py` | `Db`: read, write, SQL by hand | P18, built |
| `data/page.py`, `v2-db::Page`, `v2-python::page` | Pages: routes that Rust answers without Python | P19, built |
| Guard | Tenant filter, policy check | P25, P26 |
| `data/tx.py`, `v2-db::Lease` | Transactions, savepoints, retries, idempotency keys | P20, built |
| Migrations | Schema diff, migration files | P21, built |
| Batcher | N+1, query cache | P22, built |
| Doctor | Analysis and warnings | P23, built |

The plan had a Rust crate `v2-orm` for the SQL text. Python makes it instead: a model has only a few statements, they are made once, and the text costs nothing on later calls. Everything that runs for each row is in Rust.

## Data structures

| Name | Shape | Notes |
| --- | --- | --- |
| `Meta` | table, columns (`ColumnMeta`), key, references, rules, statements | Made at the first use |
| `Select` | Model, conditions, order, limit | Frozen. Values never become text |
| `Pool` | At most `size` connections, FIFO wait queue with timeout | Default 30 for each worker. Unused ones close after 5 minutes |
| `StmtCache` | Per connection LRU of prepared statements, cap 256 | Keyed by the SQL text |
| `Batcher` | Per request map: `(model, key column) -> pending keys` | Flushed at next await point, max 1,000 keys per batch |
| `Identity` | Per request map: `(model, key) -> object` | Loading the same row twice in one request gives the same object. Never shared between requests |
| Query statistics | fingerprint, count, total time, rows, failures, route | Up to 65,536 recently used groups per pool |

## Limits and defaults (targets)

| Limit | Default |
| --- | --- |
| Pool wait | 2 s, then `E_POOL_TIMEOUT` |
| Statement timeout | 5 s |
| Transaction timeout | 10 s |
| Rows of a query without a limit | 1,000, then an error. For a route without Python a startup error (P19) |
| Retry on deadlock | 3 times, with jitter |
| Rows per batch load | 1,000 keys |

## Connections and values (P17)

| Topic | Rule |
| --- | --- |
| Values | Always sent next to the SQL, never inside it. PostgreSQL says which type each place has. A value that does not fit is an error, never a cut or rounded number |
| A query that is given up | The server gets a cancel request, and the connection is closed. A late cancel can then never hit the query of somebody else |
| A server that does not answer | The query ends 1 s after the statement timeout |
| A lost connection | The query fails, because nobody knows if it had an effect. The next one gets a new connection |
| A changed table | A prepared statement that is out of date is prepared again, once |
| TLS | 1.3 only. Always checked against the certificates of the system or your `ca`. It is never given up in silence. Off only for this computer, or with `tls = "off"` |
| Errors | Code, message and constraint. What PostgreSQL says about a value of the wrong form is replaced, and its `detail` is left out, because both repeat the value |
| SQL by hand | Only statements that read or change rows. What a function can change on the connection, such as a setting or a lock, is undone before the next use |
| Cannot be read | `bytea`, `time`, `interval` and arrays in results. Use a cast, or `to_jsonb(...)` |

Tests start their own server with `tests/postgres.sh`. It takes the programs from `VECTOR_TEST_PG` or `PATH`.

## Models (P18)

```python
class Customer(Model):
    id: int = key()
    mail: Annotated[str, MaxLen(254), Unique()]

class Order(Model, unique=[("customer_id", "product")], index=[("state", "created")]):
    id: int = key()
    customer_id: Annotated[int, Ref(Customer)]
    product: Annotated[str, MaxLen(80), Index()]
    quantity: Annotated[int, Range(1, 1000)] = 1
    state: Literal["open", "done"] = "open"
    size: Size | None = None                  # a dataclass, stored as JSON
    created: datetime = now()
```

| Topic | Rule |
| --- | --- |
| Objects | Frozen dataclasses. They can be shared between tasks, and can be the answer of a handler |
| Defaults | What the database fills in: `key()` and `now()`. An `int` key is counted, a `UUID` is version 7, a `str` must be given |
| Rules | Stand in `Annotated`: `Range`, `MinLen`, `MaxLen`, `Unique()`, `Index()`, `Ref(...)`. The database checks them, so they also hold for other programs |
| `Ref` | A foreign key with an index. `on_delete`: `restrict`, `cascade` or `set_null` |
| Names | `OrderItem` is `order_items`, or `table="..."`. Always quoted |
| As a request | Refused at the start, because a client could then set every field. Take a dataclass and use `Order.of(new, customer_id=...)` |

| Python | PostgreSQL |
| --- | --- |
| `int`, `float`, `bool`, `str` | `bigint`, `double precision`, `boolean`, `text` |
| `date`, `datetime`, `UUID`, `Decimal` | `date`, `timestamptz`, `uuid`, `numeric` |
| `Literal`, `Enum` | `text` or `bigint` with a check |
| `list[...]`, a dataclass | `jsonb`, checked against its type when it is written |
| `Secret` | Not possible yet |

## Queries (P18)

```python
await db.get(Order, 5)                        # 404 for the client if it does not exist
await db.find(Order, 5)                       # or None
await db.all(query(Order).where(Order.state == "open", Order.quantity >= 5).newest().limit(20))
await db.first(...), await db.count(...)
full = await db.load(OrderFull, 5)            # with its children, see docs/dev/data.md
order = await db.add(Order.of(new))           # the row as it is stored, with its key
order = await db.update(order, quantity=6)
await db.delete(order)

await db.sql(t"SELECT product, sum(quantity)::bigint AS pieces FROM {Order} "
             t"WHERE {Order.created} > {since} GROUP BY product", into=Total)
```

| Topic | Rule |
| --- | --- |
| Conditions | `== != < <= > >=`, `.in_()`, `.contains()`, `.starts_with()`, `.icontains()`, `.istarts_with()` (no case), combined with `&`, `\|`, `~`. `and` and `or` are an error, because Python would drop one side |
| `None` | As in Python: `!= 5` and `~(...)` include rows without a value |
| No limit | Up to 1,000 rows. More is an error, never a list that is cut off |
| Broken rules | A duplicate is `E_CONFLICT`, a wrong value or reference is `E_VALIDATION`, each with the name of the field |
| SQL by hand | Only as a t-string. A value in braces is sent next to the SQL. Models and columns become names. An f-string is refused, so an injection cannot be written by accident |
| The class (`into`) | Always needed when the statement gives rows: a `Model`, or a dataclass with the names and types of the columns. Rows are never dicts. A write without `RETURNING` needs none |
| Cancelled | When the request ends early, the server stops the statement |
| Storing | In a command, in its transaction. Elsewhere each call on its own, unless inside `db.transaction()` |

Planned: `db.sql` for admins (P26).

`db.create_tables(Customer, Order)` makes the tables, for isolated tests. For applications use `vector db migrate`. In a test, `App(Orders, config={"database": {...}})` uses a real database, and `provide=[FakeDb()]` a class of your own that extends `Db`.

## Batching, caching and replicas (P22, built)

Async database routes allocate their read maps on demand. Each attempt keeps at most
4,096 identity entries and 4,096 reference keys. Above 4,096 simultaneous waiters,
additional reads go directly to the database. Streams and calls outside a request
retain no rows. Each retry gets fresh state. The key type must match the model.

Concurrent `get` and `find` calls share one `WHERE key = ANY($1)` per model, database
and transaction or savepoint, up to 1,000 keys per statement. Sequential lookups prefetch
the other keys from the same group of references. The warning names the route and models
once per compiled route. Cancelling the last waiter cancels the query. Writes, raw SQL
and rollbacks discard all remembered rows. A generation prevents late results from
repopulating them. Locks and `fresh=True` always query the database.

`db.all(select, cache="30s")` opts into a bounded least-recently-used cache. Its key
includes tenant and `Caller.user_id` (or public scope), model, SQL, typed parameters
and requested lifetime. Without a caller or public route, a read bypasses the cache.
Transactions and locks bypass it too.
Nested values are copied. Entry and byte limits apply together. Successful commits
invalidate affected tables and cascade/set-null dependents. Savepoint changes propagate
on release. A rollback preserves shared entries. Raw SQL invalidates all on commit.
An uncertain commit also invalidates affected entries. A matching in-flight load
invalidated by a commit cannot refill the cache. Concurrent misses for the same
key share a load outside the callers' transactions. Each caller keeps its own
deadline and cancellation. A failed load leaves the key empty.

The worker-local cache core also serves [typed cached methods](04-developer-api.md#cached-methods-p37).
Defaults allow 256 entries and 8 MiB of accounted storage, including keys and
tags, with values capped at 1 MiB. Entry expiry is jittered downward by up to
10% of the requested TTL. Other workers and external writers can leave stale
entries until expiry. Cache invalidation is local to the app instance.

`@query(replica=True)` and `query(Model, replica=True).page(...)` take turns among
healthy read-only pools. Both lanes fall back to the primary on unavailability or
SQLSTATE 40001, once. A background task samples the primary flush position, WAL
receiver presence and standby receive/replay positions every 250 ms plus probe time.
It tracks the oldest sampled outstanding WAL and excludes unknown or disconnected
standbys. Idle time alone does not count as lag. Sampling is approximate and does
not guarantee read-after-write consistency. Cache and replica reads cannot be combined.

## Pages (P19)

A query with `.page()` in a unit is a `GET` route that Rust answers alone. Python only writes its statements, once, at startup.

```python
@unit
class Orders:
    recent = (
        query(Order, path="/")                     # path, public, essential as for @query
        .where(Order.tenant == Caller.tenant)      # filled in for each request
        .newest()
        .filter(Order.state)                       # ?state=open
        .only(Order.id, Order.product, Order.state)
        .page(20, most=100)                        # ?limit=1..100, 20 when not sent
    )
```

| Topic | Rule |
| --- | --- |
| Answer | `{"rows":[...],"next_cursor":...}`. The rows have the same bytes as a Python handler that returns the models (a test compares them) |
| Next page | `?cursor=` with the `next_cursor` of the answer. It holds the sort values of the last row: base64url, no padding, of `length:text` for each. The next page starts after that row, also when rows were added in between. A cursor that this page did not make is a 400 for the field `cursor` |
| Order | The sorts, then the key, the way of the last sort, so equal rows keep their order. Sort values must not be `None` or JSON, and their text must fit into 512 bytes |
| Tenant | `Caller.tenant` stands for the tenant of the caller, as a bound value. A changed cursor can only move the start, never pass the conditions. A public page cannot use it |
| Statements | One for each way of asking, made at startup: with or without each filter (at most 6), with or without a cursor. One row more than the limit says whether there is a next page |
| Without `.page()` | A query that stands in a unit is a startup error, since it would have no limit. A name that starts with `_` is only for the code |
| In code | `db.all()` refuses a page, and `Caller.tenant` outside a page |
| Threads | The request is checked on the network thread. The query and the JSON run on the database thread. A client that leaves stops the query on the server |
| Failures | As for Python handlers: 503 for a busy or lost database, 504 for a timeout, 500 for the rest with the reason in the log |
| Tests | A page needs the real database. A `Db` of your own cannot serve it, and the start says so |

## Automatic behaviors

| Item | Behavior | Phase |
| --- | --- | --- |
| Tables, relations, queries from `Model` | Schema and plan built from classes | P18 |
| Transaction per `@command` | Commit on success, rollback on error, release connection | P20, built |
| Retry on deadlock | Retries stop if an outside call was made | P20, built |
| Isolation level | Always settable per command | P20, built |
| N+1 loads batched in a request, with a warning | Batcher | P22, built |
| Version check for lost updates | `version` column, `WHERE version = ?` | P20, built |
| Atomic `decrement` | `UPDATE ... SET q = q - $n WHERE q - $n >= $least` | P20, built |
| `.lock()` for row locks | `SELECT ... FOR UPDATE` | P20, built |
| Migration written when a model changes, applied in dev | Schema diff | P21, built |
| UAT and release need review. Dropping data needs approval | Gate in `vector db migrate` | P21, built |
| Values always sent as parameters | Binder | P17 |
| Tenant filter always added | Guard adds `tenant_id = $n` | P25, built |
| Opt out explicit and audited | `unscoped()` writes an audit record | P25, built |
| `db.sql(t"...")` with bound parameters | Only t-strings | P18 |
| `vector db explain` | Runs `EXPLAIN` on a declared native page | P23, built |
| Authenticated query cache | Entries isolated by tenant and user ID | P22 and P24, built |

## Also included from the notes

### Warnings

| Warning | Phase |
| --- | --- |
| Missing indexes | P23, built |
| Full table scans | P23, built |
| Unbounded queries | P18 (error above 1,000 rows), P19 (startup error), P23 (source hints, built) |
| Duplicate queries across routes | P23, built |
| Long transactions | P20 (detect, built), P23 (report, built) |
| Outside calls inside a transaction | P20, built (with `outside()`) |

### Safety

| Item | Phase |
| --- | --- |
| Savepoints (nested transactions) | P20, built |
| Idempotency keys | P20, built |
| Database-level foreign key, unique, check constraints | P18 (declare), P21 (migrate) |
| SQL firewall: AST, identifiers, types, policy | P26 |
| Admin-only raw mode, audited | P26 |

### Operations

| Item | Phase |
| --- | --- |
| Connection leak monitoring | P23, built |
| Pool pressure monitoring | P23, built |
| Opt-in replica reads, writes on primary | P22, built |
| Query cache | P22, built |
| `vector db doctor` | P23, built |
| `vector db analyze` | P23, built |

## Database diagnostics (P23, built)

Run `vector db doctor` to check the configured primary, standby availability,
migrations, missing tables and schema drift. It counts other sessions visible for
the same database and role, including lock waits, long transactions and overdue
idle transactions. It never fetches their SQL. A warning calls for review.

`vector db analyze` compares base page statements and shows table scan counters
since the PostgreSQL statistics reset. It flags direct `db.all(Model)` and
`db.all(query(...))` expressions without an explicit limit when source is available.
It cannot trace a select passed through a variable. The index hints check the
leading column of valid non-partial indexes for foreign keys and page conditions
or filters. Check the actual workload before building an index. A sequential scan
can be the best plan on a small table. No command creates an index.

`vector db explain Unit.name` plans one native page in a read-only transaction.
It uses the first page without optional filters and a placeholder tenant where needed.
Only plan node types and numeric estimates are shown. The command does not accept raw
SQL or execute the endpoint. Analysis is capped at 256 routes and units, 256 tables
in the scan report, 8,192 catalog columns and 256 plan nodes per page.

### Worker snapshots

Call `db.diagnostics()` on the worker event loop. The returned dict is a copy.
`pool` includes capacity, in_use, idle, waiting, timeouts and oldest_ms. Pool counts
include native pages. A connection being established or cleaned can hold a permit
without being a live lease. Wait timeouts exclude SQL statement timeouts.
The monitor checks every 100 ms and warns once per pressure or overdue episode.
Lease age above `database.long_transaction` is a possible leak, not proof of one.
It never terminates a session. Check the duration of legitimate queries first.

`queries` groups calls through the Python database bridge by route and a digest
of the statement text. It excludes bound values and stores no SQL. The count
includes failed and cancelled calls, and total_ms includes waiting for the pool.
`duplicates` lists fingerprints seen on several routes. Native page shapes are
compared by `vector db analyze`. Each standby has its own snapshot in `replicas`.
These counters live only in the worker and disappear when the pool closes.

## Transactions (P20)

```python
@unit
class Orders:
    db: Db

    @command(isolation="serializable", idempotent=True)
    async def create(self, new: NewOrder, caller: Caller) -> Order:
        await self.db.change(Stock, new.product, Stock.quantity.decrement(new.quantity))
        try:
            async with self.db.transaction():          # a savepoint
                await self.db.add(Coupon.of(new))
        except Conflict:
            pass                                       # only the coupon is undone
        outside("mail")                                # no retry from here on
        return await self.db.add(Order.of(new, tenant=caller.tenant))

class Stock(Model):
    id: int = key()
    quantity: int
    version: int = version()                           # lost updates become 409
```

| Topic | Rule |
| --- | --- |
| A command | An `async def` command runs in one transaction. It starts with the first statement, so a command without the database pays nothing. Commit before the answer goes out: a failed commit is the answer. Rollback when it raises |
| Queries and pages | No transaction. Each statement on its own, as before |
| Tasks | All tasks of a command share its transaction, and their statements take turns. A task that outlives its command gets "the transaction has ended" |
| `db.transaction()` | Inside a transaction a savepoint, else a transaction of its own. While a savepoint is open, other tasks of the command wait with their statements, so its rollback undoes nothing of theirs. The engine names savepoints `v1`, `v2`, ..., never twice in one transaction |
| A failed statement | PostgreSQL refuses the rest of the transaction. The next statement says so and points to `db.transaction()`. A transaction that failed this way is never reported as stored |
| Isolation | `read committed` (default), `repeatable read`, `serializable`. A savepoint has the one of its transaction. `db.transaction(read_only=True)` |
| Run again | After a deadlock (`40P01`) or a serialization failure (`40001`), up to 3 times, after 10, 20 and 40 ms with jitter. Each try gets the arguments made again from the request, as the client sent them. Then `E_CONFLICT`, 409 |
| Outside calls | Calls to other units are in the same transaction, so they are no outside calls. A call to mail, a payment or another service cannot be undone: say `outside("mail")` before it. Then the command does not run again, and the call is logged when the transaction already holds locks. The framework has no outside client yet, so nothing says it for you |
| Time limit | `transaction_timeout` (10 s): the server ends the session of a longer transaction, waiting between statements included. The client gets 504. A transaction longer than `long_transaction` (1 s) is logged |
| Locks | `.lock()` on a query (`FOR UPDATE`), `nowait=True` (409 at once) or `skip_locked=True` (leave them out). `db.get(..., lock=True)`. Only inside a transaction, else the lock would end at once. Not with `count()` or pages |
| Version | `version: int = version()`: starts at 1, and every write adds 1. `db.update` and `db.delete` write only the version they read. Else `E_CONFLICT`, 409, and nothing is overwritten |
| Atomic change | `db.change(Stock, id, Stock.quantity.decrement(2))`: the database changes its own value, so changes at the same time never get lost. `decrement(n, least=0)` and `increment(n, most=None)`. When the bound would be passed, nothing changes and the client gets 409. `n` is above 0 |
| Connection | A lease that is dropped inside a transaction is rolled back before the pool gives it out again. If that fails, the connection is closed |

### Tenant operations (P25)

Declare `class Order(Model, tenant=True)` with a required `tenant_id: str`
column, or use `tenant="org"` to name another string column. Omit its value
on inserts. The ORM fills it from the caller. Supplying the tenant on a
scoped insert or changing it on update is an error. Existing classes without
the declaration remain global, even if a column happens to be named tenant_id.

The database receives a bound tenant value for keyed operations, query
filters, counts, locks, batched reads, pages, writes and version checks.
Replica reads use the same predicates. Worker cache entries include tenant
and user. Reference changes lock the referenced row on the primary through
the write and reject a target outside the source tenant. Use `db.update`
to change a reference. Global models cannot reference tenant models.
References from a tenant model to a global model require restrictive deletion.
Primary keys are table-wide. On a tenant model, `Unique()` and groups such
as `unique=[("region", "alias")]` put the tenant column first, exactly once.
Two tenants can use the same email. A duplicate within one tenant still
returns 409 with the declared field name.

Only use `Unique(across_tenants=True)` for values that must be unique across
all customers. A duplicate error then reveals that another customer may
already use the value. Global models keep table-wide uniqueness.

For existing applications, run `vector db generate` and `vector db inspect`.
Review each replacement of a global unique constraint with a tenant-first
constraint. Apply the displayed digest with `vector db apply --approve DIGEST`.
Until the migration is applied the old global constraint still leaks conflicts.
Plan for write blocking when PostgreSQL builds the replacement index.
Rollback to global uniqueness will fail if tenants now share a value.
Check existing data for matching tenant references before enabling this mode.

For trusted maintenance code, import `unscoped` from `vector2` and use
`with unscoped():` inside the task performing the operation. Each entry emits
a warning on `vector2.audit` with the route and caller identity when available.
It records no SQL, bound values or returned rows. The grant ends on block exit
and does not transfer to child tasks. Maintenance bypasses batching, query
caching and replica routing. Supply the tenant when seeding rows.

Raw SQL may access a table indirectly through a view or function. When a
registered tenant table exists in the database, use the audited block for
all `db.sql` statements there. Direct references to a registered tenant table
are refused outside the block even before the catalog lookup. Import all
tenant models before serving. The registry holds at most 4096 table names.
This guard covers the framework API. Use database privileges for separate
clients and external maintenance.

### Idempotency keys

With provider authentication, saved replies also belong to the verified user.
The subject is appended to the route with a colon, so an old tenant-only reply
cannot be returned to a newly authenticated user.

`@command(idempotent=True)` reads the header `Idempotency-Key`: 1 to 255 visible ASCII characters, else 400 for the field in `header`. The key is kept with a digest of the request: the method, path and query, and the JSON body in a canonical form (spaces and member order do not matter; `1` and `1.0` differ; a body that is not JSON is compared byte for byte). The same key with another request gets 422 `E_IDEMPOTENCY_KEY`. Keys stored before this version still match their request.

| Case | Answer |
| --- | --- |
| New key | The command runs. Its answer is stored in the same transaction, so it is stored only if the command is |
| Same key, same request | The stored answer, with the same bytes. The command does not run |
| Same key, other request | `E_IDEMPOTENCY_KEY`, 422. The request is method, path, query and body (SHA-256) |
| Same key, first one still running | `E_CONFLICT`, 409 |
| Failed command | Nothing is stored, so the key can be sent again |
| After 24 hours | The key is free again, for any request |

A key belongs to the tenant of the caller and the route: two tenants with the same key never see the answer of the other. A public command cannot be idempotent, because all its clients would share one space of keys. The key is claimed with an `INSERT` before the command runs. Under `repeatable read` or `serializable` the snapshot can be older than a key that another request stored; the claim then fails as a serialization failure, and the command runs again with a new snapshot and gets the stored answer. It never runs twice. The answers are in the table `vector2_idempotency`, created by the first migration (P21). Old rows are deleted when their key comes again. A job that deletes the rest comes with jobs (P35).

## Migrations (P21)

Edit classes in `features/*/models.py` and save. The dev loader discovers these modules,
models defined in loaded project modules and their referenced models. It applies new tables
and nullable columns before switching servers. A failed migration keeps the previous server.
For a rename run `vector db generate --rename items.label=title` or `--rename items=products`.
Vector never guesses renames. Review the plan before confirming. Add required fields as nullable,
deploy compatible code, backfill existing rows in bounded batches, then require the field.

The compiler uses PostgreSQL temporary tables in a savepoint and reads the same catalog fields
for models and live tables. The migration role needs temporary table access, public schema DDL
permissions and access to the managed tables. Only regular tables in public are supported.
Schema comparison covers model columns, defaults, keys, checks, foreign keys and indexes.
Unrelated tables, grants, triggers and policies are outside this comparison.

Commit the generated `migrations/*.json` with the corresponding models. Treat these files as
trusted project code. Each file includes the previous checksum. The database records versions
and checksums in `vector2_migrations`. Apply checks the chain and live schema, runs the pending
steps in one transaction under an advisory lock, then verifies each result before commit.
Rollback generates inverse steps for the latest revision. It refuses the initial revision,
lost values, unsafe type changes and drops that would discard data. A rollback leaves the file
pending. Stop dev reload before rolling back and align the project files before restarting.

On existing databases use `vector db baseline` with the original model definitions.
Review the exact match first. Missing idempotency storage is added, existing records survive.
The initial migration must be in place before serving idempotent commands.

## Native query lane gate (P19)

Same work as [03](03-performance.md) but with PostgreSQL. Go uses `pgx` with identical SQL and pool size. Rules: zero wrong answers, tenant filter proven by tests, throughput at least 100% of Go and p99 at most 100%. These are targets until measured.

## Failure cases

| Failure | Result |
| --- | --- |
| Pool empty | Wait up to timeout, then `E_POOL_TIMEOUT`, 503 |
| No connection, or lost mid-query | `E_DATABASE_DOWN`, 503 |
| Statement timeout | `E_DEADLINE`, 504 |
| Connection lost mid-query, or during `COMMIT` | `E_DATABASE_DOWN`, 503. Never run again, because nobody knows if it was stored |
| Cancel during query | Cancel request to PostgreSQL, rollback |
| Deadlock or serialization failure | The command runs again, up to 3 times, then `E_CONFLICT`, 409 |
| Transaction longer than its limit | The server ends it, `E_DEADLINE`, 504 |
| Row locked, with `nowait` | `E_CONFLICT`, 409 |
| Version mismatch | `E_CONFLICT`, 409 |
| Unsafe migration | Blocked until approved |
| Tenant column missing on a tenant model | Startup error |

## Not built (or later)

Repository API layer (units replace it), multi-database drivers beyond PostgreSQL (after Linux), distributed transactions (Saga and outbox come in P36), and "VectorORM Intelligence" suggestions applied automatically (suggest only).
