# How Vector2API is built

For a developer who sees the code for the first time. Python declares what the app
is. Rust does the work of a request.

## The big picture

```mermaid
flowchart TB
  app["Your app (Python): units, services, repos, models"]
  py["vector2._engine: engine/python"]
  engine["Engine (Rust): engine/*"]
  contract["C contract: engine/abi"]
  modules["Modules (Rust libraries): modules/*"]
  outside["Databases, brokers, other services"]
  app --> py --> engine
  engine --> contract
  contract --> modules
  modules --> outside
```

- The engine has the network, the routes, the checks and the answers. It never
  uses the code of a module.
- A module is its own compiled library with a `module.toml`. It talks with the
  engine only through the C types of [`engine/abi`](../engine/abi/src/lib.rs).
  A Rust module uses [`engine/sdk`](../engine/sdk/src/lib.rs), so it needs no
  `unsafe` code. The [loader](../engine/loader/src/lib.rs) finds the installed
  modules, checks them and routes calls to their services.
- [`engine/python`](../engine/python/src/lib.rs) is the only crate that knows
  Python.

## The threads of a worker

A worker is one process. `[server] workers` starts several on one port, and a
[supervisor](../engine/server/src/workers.rs) watches them.

```mermaid
flowchart LR
  net["Thread vector2-net: tokio, HTTP, checks"]
  inbox["Queue: inbox"]
  python["Python thread: asyncio loop"]
  module["One thread per async module: v2-NAME"]
  net -- "request for Python" --> inbox
  inbox -- "eventfd wakes the loop" --> python
  python -- "answer" --> net
  net -- "route without Python" --> module
  python -- "await a @db call" --> module
  module -- "answer" --> net
  module -- "answer" --> python
```

- The [network thread](../engine/python/src/host/net.rs) never takes the GIL.
- It puts a job into the [inbox](../engine/python/src/bridge/inbox.rs). One
  signal covers all jobs of one turn.
- A module with async services has [its own thread](../engine/sdk/src/worker.rs).
  Calls and answers travel in batches.
- Some blocking work, such as reading a file to send, runs on extra threads.

## The way of one request

```mermaid
sequenceDiagram
  participant C as Client
  participant T as Transport
  participant A as App (runtime)
  participant P as Python thread
  participant M as Module
  C->>T: head of the request
  T->>A: admit
  A-->>T: refusal, or an admitted call
  C->>T: body
  T->>A: run
  alt route without Python
    A->>M: db.run/1
    M-->>T: finished JSON
  else route with a Python handler
    A->>P: job in the inbox
    P->>M: db calls, when awaited
    M-->>P: rows
    P-->>T: answer
  end
  T-->>C: response
```

1. The [transport](../engine/transport/src/lib.rs) reads HTTP/3, HTTP/2 or
   HTTP/1.1.
2. [`admit`](../engine/runtime/src/app.rs) finds the route and checks the
   credentials, the places and the rate limits. A refused request costs no
   Python, unless the app has a method that rewrites such errors.
3. `run` gets the body and gives the answer now, or later.
4. **Without Python:** some routes are one `@db` call. The network thread sends
   it straight to the module, which gives finished JSON. See
   [`direct.rs`](../engine/python/src/host/direct.rs).
5. **With Python:** [`submit`](../engine/python/src/bridge/inbox/submit.rs)
   queues the job. [`_loop.py`](../engine/python/python/vector2/_loop.py) runs it:
   guards, providers, the handler, then the end of the transaction. The values it
   needs come from [`Steps`](../engine/python/src/host/steps.rs).

A program without Python starts the same [server](../engine/server/src/lib.rs).

## Layers of the engine

A crate uses only crates of a lower layer (tests of a crate may use more).
[`test_structure.py`](../tests/python/test_structure.py) reads every
`Cargo.toml` and keeps this order.

| Layer | Crates in `engine/` |
| --- | --- |
| 0 | `abi`, `circles`, `dpop`, `flow`, `personal`, `schema`, `valkey` |
| 1 | `core`, `sdk` |
| 2 | `config`, `inject`, `router`, `security` |
| 3 | `loader`, `runtime` |
| 4 | `transport` |
| 5 | `server` |
| 6 | `cli` |
| 7 | `python` |

[`runtime`](../engine/runtime/src/lib.rs) does no I/O, so any transport can drive
it. [`schema`](../engine/schema/src/lib.rs) knows nothing about HTTP.

## Three project shapes

`[shape] kind` in `vector.toml` chooses one. The code of a feature stays the same.

```mermaid
flowchart LR
  subgraph monolith
    m["one app, no rules between features"]
  end
  subgraph modular
    a["feature orders"] -- "only through api.py" --> b["feature payments"]
  end
  subgraph services
    s1["service shop"] -- "signed call, TLS both sides" --> s2["service billing"]
  end
```

- `modular` is the default. See [borders.md](borders.md).
- `monolith` switches the rules between features off.
- `services` runs one app for each service, with the module `remote`, which is a
  trial. See [services.md](services.md).

## One feature

```text
features/orders/
  __init__.py   orders = Feature(OrdersApi)
  unit.py       paths and who may call them
  dto.py        what comes in and goes out
  service.py    the rules of the business
  repo.py       the @db functions
  model.py      tables, private
  errors.py     your own errors, and @on_error
  api.py        what other features may use
  test_orders.py
```

```mermaid
flowchart LR
  unit["unit.py: @unit, @query, @command"]
  service["service.py: @service"]
  repo["repo.py: @repo, @db"]
  model["model.py: Model"]
  dto["dto.py: typed classes"]
  errors["errors: subclasses of VectorError"]
  unit --> service --> repo --> model
  unit -.-> dto
  service -.-> errors
```

- The direction is unit, service, repo, model. `dto.py` imports none of them.
- `vector2 new feature NAME` writes such a feature. See [tools.md](tools.md).
- An error the client may see is a subclass of `VectorError`. See
  [errors.md](errors.md).

## How a declaration becomes a route

The decorators in [`declare.py`](../engine/python/python/vector2/declare.py) only
mark a function. Nothing here runs again for a request.

```mermaid
flowchart LR
  marks["marks: @unit, @query, @command"]
  compile["declare: read the type hints"]
  op["Operation: checks, arguments, answer"]
  route["Route"]
  router["App and router"]
  marks --> compile --> op --> route --> router
```

- [`declare/units`](../engine/python/src/declare/units/mod.rs) turns each method
  into an operation. A wrong declaration stops the start with a message.
- [`host/read`](../engine/python/src/host/read/mod.rs) reads the features, the
  wiring and the settings.
- [`host/routes.rs`](../engine/python/src/host/routes.rs) makes the routes of the
  [router](../engine/router/src/lib.rs).

## How a `@db` function becomes a plan

The body of a `@db` function is not run for a request. It is traced at the start.

```mermaid
flowchart LR
  fn["@db function"]
  trace["trace once: a plan of steps"]
  load["db.load/1: decode and check"]
  compile["compile: statements in trips"]
  prepare["driver prepares them"]
  request["request: db.run/1 fills values"]
  fn --> trace --> load --> compile --> prepare --> request
```

- [`decorator.py`](../modules/db/core/python/vector2/db/decorator.py) marks,
  [`load.py`](../modules/db/core/python/vector2/db/load.py) traces and loads.
- A [plan](../modules/db/core/src/plan.rs) has no SQL and no database name.
- The [compiler](../modules/db/core/src/compile.rs) puts the tenant and the other
  rules into every read and write. The result is a
  [program](../modules/db/core/src/program.rs).
- A [driver](../modules/db/core/src/driver.rs) turns it into what its database
  runs. A request only fills in values.

## `lock=`, from the request to the answer

Of all commands with one lock name and one tenant, one runs at a time. The rules
for you are in [database.md](database.md#one-at-a-time-lock).

```mermaid
sequenceDiagram
  participant L as _loop.py
  participant D as db (Python part)
  participant M as db module (Rust)
  participant S as Database
  Note over L: the start refuses a database without this lock
  L->>D: name the lock of this command
  D->>M: first db call, with lock name and tenant
  M->>M: number of the lock, wait in line
  M->>S: BEGIN with the lock, first statement
  L->>D: handler ended
  D->>M: db.end/1
  M->>S: COMMIT
  M-->>L: after the commit is on the disk
  L-->>L: answer the client
```

- [`declare/lock.rs`](../engine/python/src/declare/lock.rs) checks the name.
- [`lock.py`](../modules/db/core/python/vector2/db/lock.py) keeps it for the
  command, and [`first.py`](../modules/db/core/python/vector2/db/first.py) sends
  it with the first call.
- [`lock.rs`](../modules/db/core/src/lock.rs) makes the number of the lock from
  name and tenant. In one process at most two transactions hold a connection for
  one lock. The others wait in line without one.
- [`glue_lock.rs`](../modules/db/core/src/glue_lock.rs) begins the transaction. A
  command that the engine answers without Python uses `db.run_locked/1`.
- PostgreSQL may give the lock to the next command before its own commit is on
  the disk ([`early.rs`](../modules/db/sql/postgres/src/early.rs)). The answer
  still waits for the disk.
