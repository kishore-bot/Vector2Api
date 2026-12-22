# 01. Principles

## The goal in one sentence

The developer writes only business logic. Vector2API does the rest, shows what it did, and lets the developer change any part of it in one place.

"Less code" and "more control" fit together when each automatic behaviour has three parts:

| Part | Meaning | Example |
| --- | --- | --- |
| **A short default** | Works with zero lines | Every command runs in a transaction |
| **One explicit override** | One word, in one place | `@command(isolation="serializable")` |
| **A way to see it** | A command prints what the default did | `vector explain` shows the transaction of each route |

Magic hides things. Vector2API never hides anything: it decides for you, then shows what it decided.

## The six rules

1. **Business code only.** No hand-written controller, service or repository layers. No base classes, no constructors, no long parameter lists for dependencies. A generic repository is built in (see [07](07-data-and-storage.md)), so a repository class is written only when it adds custom queries.
2. **Types are the configuration.** A type says what is checked, what is injected, what becomes a column and what is secret.
3. **Every default can be seen.** `vector explain`, `vector db explain`, Guard and Pulse show what the framework did and why.
4. **Every default can be changed in one place.** In the decorator, in `vector.toml`, or in a named rule set. Never in three places.
5. **Safe by default, unsafe only with a word you can search for.** `public=True`, `unscoped()`, `outside()`, raw SQL as admin. A review finds every unsafe spot with one search.
6. **One way to do each thing.** No two styles to learn and to choose between.

## The whole language a developer learns

About 20 words cover a normal app.

| Word | Does | Status |
| --- | --- | --- |
| `@unit` | A class for one business area. Gets a route from its name (`Orders` becomes `/orders`) | Built (P07) |
| `@query`, `@command`, `@stream` | Read, change, or send a live stream | Built (P07, P09) |
| `db: Db`, `payments: Payments` | Fields on the unit. Filled by type, never by constructor | Built (P07, P08) |
| `Inject[...]` | The rare case: a value made new for each request | Built (P07) |
| `Model` | A table. Columns, keys and checks come from the types | Built (P18) |
| `MaxLen`, `Range`, `Unique()`, `Index()`, `Ref(...)` | Rules on a field | Built (P18) |
| `query(Order).where(...).newest().page(100)` | A safe query without SQL | Built (P18) |
| `db.sql(t"...")` | Your own SQL, still checked by the SQL guard | Built (P26) |
| `settings`, `Secret` | Typed config from `vector.toml`, secrets stored encrypted | Built (P15, P16) |
| `@job`, `@event`, `publish`, `@listen` | Background work and events, safe across crashes | Built (P35, P36) |
| `@cached`, `invalidate` | A cache with protection when many callers miss at once | Built (P37) |
| `@on(cpu)`, `@on(blocking)` | Says where heavy work runs. No threads to manage | Built (P09) |
| `scope(deadline=...)` | A time limit for a block of work | Built (P09) |
| `Caller` | Who is calling: user, tenant, permissions | Built (P24, P25) |
| `Repo[T]`, `Storage` | Built-in repository and file storage | New, see [07](07-data-and-storage.md) |

The first screen of a real app:

```python
@unit
class Orders:
    db: Db
    payments: Payments

    @query(allow="orders:read")
    async def recent(self) -> list[Order]:
        return await self.db.all(query(Order).newest().page(100))

    @command(allow="orders:create", idempotent=True)
    async def place(self, item: str, qty: Annotated[int, Range(1, 99)]) -> Order:
        order = await self.db.add(Order(item=item, qty=qty))
        await publish(OrderPlaced(order.id))
        return order
```

From these lines alone the developer gets: two routes on HTTP/3, input checks, the permission check, a tenant filter, a transaction, a retry-safe key, an event in the same transaction, the OpenAPI file and the MCP tools, plus Pulse records.

## The control map

This table is the promise. Every automatic behaviour must have a row.

| Automatic | See it with | Change it with |
| --- | --- | --- |
| Route from the class and method name | `vector explain` | `@query(path=...)` |
| Injection by type | `vector explain` (injection graph and start order) | a `@provider` function |
| Input checks from types | the OpenAPI export | `Annotated[..., rule]` |
| Transaction for each command (P20) | `vector explain` | `isolation=`, `outside()` |
| Tenant filter on every query | `vector db explain` | `unscoped()` (searchable, logged) |
| SQL guard on raw SQL | `vector security` (scanner) | admin role, reviewed |
| Migrations from models | `vector db status`, `vector db generate` | a reviewed migration file |
| Where heavy work runs | Pulse and the profiler | `@on(cpu)`, `@on(blocking)` |
| Overload protection | Pulse (shed counter) | `Limits`, `max_inflight=` on a unit |
| Cache keys and isolation | `vector explain` | `@cached(share="tenant", ttl=...)` |
| Job retries and deadlines | `vector jobs` | `@job(retries=..., deadline=...)` |
| MCP tools from operations | `vector mcp` | **New:** `mcp=False` on an operation |
| Config source of each value | `vector explain` (config sources) | `vector.toml` flavor (`dev`, `uat`, `release`) |
| Storage provider | **New:** `vector config explain` | `vector.toml [storage]` |
| Project shape | **New:** `vector explain` (shape and borders) | `vector.toml [shape]` |

**New:** `vector explain Orders.place` prints the full story of one operation on one screen: route, permission, transaction, cache, events and MCP.

## Ideas for less code

### No parameter lists for dependencies (Built)

Dependencies stay on the unit as fields. Method parameters hold only the input of the request.

### Named rule sets: say the same thing once (After Linux)

```python
Admin = rules(allow="admin", isolation="serializable", deadline="2s")

@command(Admin)
async def close_month(self) -> Report: ...

@command(Admin, deadline="10s")      # one option changed, the others stay
async def rebuild_index(self) -> None: ...
```

- A rule set is plain data. It creates no class, and nothing is inherited.
- `vector explain` shows the final options of each operation and where each one came from.
- It replaces the `Contract(...)` idea from the notes in a smaller form.

### Flows: one business process across units (After Linux)

```python
@flow
async def checkout(order: OrderId):
    await step(Stock.reserve, order, undo=Stock.release)
    await step(Payments.charge, order, undo=Payments.refund)
    await step(Orders.confirm, order)
```

- Built on the existing jobs and events (P35, P36). No new queue.
- If one step fails, the undo steps run in reverse order (a saga).
- It survives a crash and continues at the step that was running.
- Pulse shows each flow as a timeline.
- A flow is plain Python. There is no `.vx` file format.

### Tests for free (After Linux, on top of P34)

From the types and permissions alone, `vector test --contracts` creates:

- for each operation: one wrong input, one missing permission, one other-tenant call
- for each model: one migration up and down
- for each event: one listener run

The developer writes only the tests for the business rules.

### Pulse instead of log lines (Built, P31)

No `print` and no log setup. Every request makes one record: route, caller, time, database time and errors, without private values. `pulse.mark("step")` adds a point in time when needed.

### One project map, folders are free (Partly built)

Vector2API finds units, models, jobs, events and flows by itself. `vector explain` and the dashboard show the app as a graph. The folder layouts are in [02](02-project-shapes.md).

## More control for developers who need it

| Need | How | Status |
| --- | --- | --- |
| Speed in one hot spot | A native extension in Rust, C or C++. It gets only the permissions it declares | Built (P43) |
| Your own SQL | `db.sql(t"...")`, still checked by the SQL guard | Built (P26) |
| Your own lifetime for an object | `@provider(scope="request")` | Built (P07) |
| Choose the transport | HTTP/3 first, plus HTTP/2, HTTP/1.1, gRPC, GraphQL, WebSocket, WebTransport, on one router | Built (P38 to P42) |
| Your own request hooks (middleware) | Not in the code (review, December 2026) | After Linux, see [05](05-feature-parity.md) |
| Start and stop hooks | Providers open in start order and close in reverse order. A separate hook is missing | Built (P07), hook After Linux |
| AI agents changing your code | Guard, a project constitution, approval for risky steps | Built (P27 to P30) |

## What we drop on purpose

| Traditional thing | Why we drop it | Instead |
| --- | --- | --- |
| Hand-written controller, service, repository layers | Three files for one action | One unit, plus the built-in `Repo[T]` |
| Base classes and inheritance | Hidden behaviour | Decorators and types |
| Constructors for dependencies | Boilerplate | Fields filled by type |
| `.env` files | Secrets in plain text, no types | `vector.toml` and encrypted secrets |
| Log setup | Noise, leaks private values | Pulse records |
| A second validation library | Two ways to say the same thing | Types and `Annotated` |
| XML or YAML configuration | Far from the code | Decorators, `vector.toml` |

## Ideas from the notes we replaced, and why

These were decided earlier. This folder does not bring them back.

| In the notes | Decision | Why |
| --- | --- | --- |
| C++26 engine at the centre | Rust engine, C and C++ only where they help | Same speed with memory safety |
| `unit.vx`, `app.vx`, flow files | Plain Python and `vector.toml` | No new language to learn or to support in editors |
| `ctx.db`, `ctx.user` namespaces | Injection by type | Types are checked, a `ctx` bag is not |
| `@Thread.auto` | `@on(cpu)`, `@on(blocking)` | The developer says what the work is, the runtime picks the threads |
| `Contract(method=POST, route=...)` | Routes from names, plus named rule sets | Less to write |
| Vector Studio desktop app | No separate desktop app. Vector Studio lives in VS Code and at `/studio` on the dev server, see [11](11-editor-extension.md) | One screen, no extra app to install |
