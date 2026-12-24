# 04 Developer API

All code here is the **planned** API. Phase in brackets.

## Example

```python
@unit                                  # /orders, from the class name  [P07]
class Orders:
    db: Db                             # injected by type              [P07]
    stock: Stock                       # another unit's contract      [P08]
    mail: Mail

    # Native lane, no Python, only the caller's tenant (P19, see 08-orm.md)
    recent = query(Order).where(Order.tenant == Caller.tenant).newest().page(100)

    @command(allow="orders:create")    # write, one transaction        [P20, P25]
    async def create(self, new: NewOrder) -> Order:
        await self.stock.reserve(new.product, new.quantity)
        return await self.db.add(Order.of(new))

    @query
    async def summary(self, id: int) -> Summary:
        async with scope(deadline="2s") as s:        # [P04, P09]
            order = s.start(self.db.get(Order, id))
            mails = s.start(self.mail.history(id))
        return Summary(order.value, mails.value)

    @stream
    def changes(self) -> Flow[Order]:             # [P09]
        return self.db.watch(Order).filter(lambda o: o.open).buffer(64)
```

No controller, service or repository layers. No base classes. No constructors. No `.env`.

## Operation kinds

| Kind | Meaning | Rules |
| --- | --- | --- |
| `query` | Read | No side effects. HTTP GET. 0-RTT allowed. May use the native lane |
| `command` | Write | POST, or `method=` PUT, PATCH, DELETE. Validated [P06]. One transaction, `isolation=`, run again after a deadlock [P20]. Never 0-RTT. `idempotent=True` reads an `Idempotency-Key` [P20]. Rules in [08-orm.md](08-orm.md#transactions-p20) |
| `job` | Background work | Retries, schedule, dead letter [P35] |
| `listen` | Durable event listener | Independent retries, deadline and dead letter [P36] |
| `stream` | Flow of values ([06](06-coroutines.md)) | HTTP GET. Back-pressure. Closed on client leave [P09] |

## Server-sent events (P38)

Request SSE from any `@stream` GET route with `Accept: text/event-stream`.
The route uses its normal bearer authentication and permissions. Use
`curl` against the `changes` operation in the example above:

```sh
curl --http3-only --cacert dev-cert.pem --no-buffer \
  -H "Authorization: Bearer ${VECTOR_TOKEN}" \
  -H 'Accept: text/event-stream' https://localhost:8443/orders/changes
```

Each SSE event carries one JSON value on its `data:` line. Its full frame
can use up to 64 KiB. Quiet streams send an SSE comment. SSE streams have a
one-hour lifetime. Requests without an explicit acceptable SSE media type
get JSON lines. Resume from a previous event ID is unavailable.

## WebSocket and WebTransport (P38)

Enable the listeners in `vector.toml` and keep the same operations.

```toml
[server]
websocket_origins = ["https://client.example"]
webtransport_port = 8444
```

Connect to the operation path and supply the same bearer token as on HTTP/3.
WebSocket uses TLS on the same numeric TCP port as HTTP/3. A browser Origin
must match one of the configured values exactly. An empty list permits
clients that send no Origin. WebTransport uses the configured UDP port and
accepts one draft02 session per connection. It checks a browser Origin
against the same list.

The upgrade selects the route and query arguments. It defaults to GET.
To call a command, send its method in the `Vector-Method` header. For a GET,
send an empty message. For a command, send the operation's JSON body.
Each reply begins with a two-byte big-endian HTTP status. Stream replies
can carry several JSON lines in one message. Status zero ends a stream.
WebTransport bidirectional streams prefix each message with a four-byte
big-endian length. WebTransport datagrams work for GET operations that
return a single small response. Datagrams can be lost or reordered.

Use an authenticated stream to listen inside a tenant room. The command
publishes after the transaction commits.

```python
@stream(allow="orders:read")
def west(self) -> Flow[OrderChanged]:
    return live_events(OrderChanged, room="west")

@command(allow="orders:write")
async def update_west(self, update: OrderChanged) -> str:
    return await publish(update, room="west")
```

Room membership is local to a worker. Publishers still declare their
event types in `publishes`. A room changes live delivery and durable
listeners still receive their declared events.

## Offline API exports (P39)

```sh
vector export openapi app.py
vector export postman app.py
vector export bruno app.py
```

The commands write `docs/openapi.json`, `docs/postman.json` and
`docs/bruno/`. Pass `--output PATH` to choose another destination.
The exports use the compiled routes. Their bytes are stable for the
same app. The app is loaded for its declarations without starting a
server, database or login provider.

Set `base_url` and, for private operations, `token` in the client.
Set the declared path, query and body variables there too. Body
variables take JSON values, including the quotes for JSON strings.
The files contain placeholder variables without credentials or
application defaults. Streams advertise SSE and NDJSON in OpenAPI.

## HTTP/2 and HTTP/1.1 (P41)

```toml
[server]
http_tcp = true
```

Clients can use HTTP/2 or HTTP/1.1 over TLS on the same port number as
HTTP/3. They use the same paths, bearer permissions, schemas and
streams. The TLS handshake negotiates the TCP protocol with ALPN.
TCP HTTP responses advertise HTTP/3 with `Alt-Svc`. Cleartext h2c
is unavailable. The TCP listener uses one worker and serves one
request per HTTP/1.1 connection so it can verify framing before
the HTTP library normalizes headers.

```sh
curl --http2 --cacert dev-cert.pem https://localhost:8443/health
curl --http1.1 --cacert dev-cert.pem https://localhost:8443/health
```

## gRPC (P40)

Install the `grpc` extra and enable gRPC on the TLS HTTP/2 listener.
The same queries and commands become unary methods. A `@stream`
operation becomes a server-streaming method.

```toml
[server]
http_tcp = true
grpc = true
```

```sh
vector export proto app.py
grpcurl -cacert dev-cert.pem -import-path docs -proto vector.proto \
  -H "authorization: Bearer ${VECTOR_TOKEN}" -d '{"path_number":"7"}' \
  localhost:8443 vector2.Inventory/Read
```

RPC fields use `path_` and `query_` prefixes, `body` for the command
body, and `value` for results. The protobuf file describes list and
explicit-null wrappers. A missing field uses the operation's normal
validation and default behavior. The HTTP/2 service uses the existing
bearer permission and tenant checks, and `grpc-timeout` can shorten
the operation deadline. Reflection is disabled in every flavor.

## GraphQL (P42)

Install the `graphql` extra and enable the GraphQL endpoint on the TLS
TCP listener.

```toml
[server]
http_tcp = true
graphql = true
```

Export the schema with `vector export graphql app.py`. Send a JSON
document with `query` and optional `variables` to `POST /graphql`.
Operation fields use `Unit_method` names and the same bearer token as
HTTP/3. Path and query arguments use `path_` and `query_` prefixes.

```graphql
query {
  Products_price(query_product_id: "7") {
    amount
  }
}
```

GraphQL `Int64` values can be sent as decimal text and return as
decimal text. A command's input is its `body` argument. Each field
checks its own permissions. Validation happens before the first
operation runs. Errors contain codes. Introspection is disabled
unless `graphql_introspection = true` is configured.

## Trusted native extensions (P43)

A C23, C++26 or Rust shared library can implement a synchronous byte
transformation. Load an approved library in an app provider. Its
descriptor is checked before serving requests.

```python
from vector2 import App, NativeExtension, provider, query, unit

@provider
def codec() -> NativeExtension:
    return NativeExtension("build/codec.so", trusted=True)

@unit
class Checks:
    native: NativeExtension

    @query(allow="checks:run")
    def verify(self, value: str) -> str:
        return self.native.call(value.encode()).decode()

app = App(Checks, provide=[codec])
```

Extensions run with the server process's full rights. Choose the
library from deployment settings under operator control and keep
native functions short and thread-safe. Input and copied output are
capped at 1 MiB per call. See [the ABI](05-engine.md#9-c23-abi-ownership-rules)
and the three examples in `native/examples/`.

## Agent streams and app tools (P49)

Install the optional `agents` extra to use LangChain, LangGraph and
the HTTPS model providers. Pass a compiled graph or an adapter with
an async `astream` method to `agent_flow` inside `@stream`. The graph
below runs a node with fixed text.

```python
from langgraph.graph import END, START, StateGraph
from vector2 import Flow, agent_flow, stream, unit

async def answer(state: dict) -> dict:
    return {"answer": "Sample response"}

builder = StateGraph(dict)
builder.add_node("answer", answer)
builder.add_edge(START, "answer")
builder.add_edge("answer", END)
graph = builder.compile()

@unit
class Help:
    @stream(allow="help:answer")
    async def answer(self) -> Flow[str]:
        return agent_flow(graph, {}, items=32, deadline="5s").map(
            lambda update: update["answer"]["answer"]
        )
```

The agent starts on the first read. When a client leaves, the request
cancels the iterator. `agent_flow` defaults to 1,024 updates and 30
seconds. Its ceilings are 4,096 updates and five minutes. An adapter's
own tasks must participate in cancellation.

From a local project, an operator can expose selected unary operations
to an MCP client. Set `VECTOR_MCP_TOKEN` in the server environment to a
caller token scoped to the intended tenant and permissions.

```sh
vector mcp --level execute --app-origin https://localhost:8443 \
  --app-ca certificates/local-ca.pem --expose Inventory.lookup
```

`execute` exposes reads. `write` also permits explicitly selected
commands. Guard can deny all app delegation with `deny_tools =
["call_operation"]`. The app checks the token, tenant and operation
permission. The audit records decisions and outcomes. Choose up to 32
tools. Each call uses a trusted loopback HTTPS origin and a 64 KiB
request and result limit.

### Model calls and budgets

Supply an `AI` provider backed by the app's PostgreSQL `Db`. Review
`vector ai schema` and apply its SQL as the deployment role before
starting an app that uses the gateway. In the following handler, `ai`
is an injected provider and `model` is a configured `Llm` from
`vector2.ai.gateway`. Provider credentials come from P16 vault settings.

```python
from dataclasses import dataclass
from vector2.ai.gateway import Message
from vector2.ai.run import run

@dataclass
class Answer:
    summary: str

async with run(steps=8, tools=4, tokens=16384, deadline="20s"):
    answer = await ai.chat(model, [Message("user", checked_question)],
                           key=request_key, output=Answer)
```

Declare a `Db` dependency in the provider and inject its `AI` result
into the unit. For example, `def gateway(db: Db) -> AI` creates
`AI(Ledger(db), tenant=Quota(...), user=Quota(...))`. Quota cost is an estimated integer count of micro-units
in your configured currency. Every call reserves its configured
worst-case token counts and prices before reaching the provider.
The default estimator charges one token per UTF-8 byte plus framing
space when deciding whether an input is small enough. The ledger stores
provider usage where available. Unknown usage retains the estimate.
Use a stable key for the same call. Retries happen after definitive
provider rejection. After an ambiguous timeout, the gateway keeps the
reservation charge and refuses another call with the same key.

The `context` helper accepts explicit scalar fields for model input.
The LangChain adapters are `chat_model`, `embeddings` and `app_tools`
in `vector2.ai.langchain`. The chat model proposes a structured tool
call. `Tools` checks the authenticated caller, Guard, arguments and
the target app, then projects explicitly declared result fields.
Commands also require a short-lived one-use approval for the exact
arguments. Issue approvals from a trusted, authenticated human-review
operation. Service instances keep these permits in the worker that
issued them.

Run `agent.ainvoke` or `agent.astream` within `async with run(...)`.
Create the adapter with a stable namespace per request. The provider
returns one complete result per turn and the agent can stream those
results and tool updates. Use `aembed_query` and `aembed_documents` for
embeddings. Disable third-party tracing for private app inputs.

### Remote MCP

`MCPServer` in `vector2.ai.mcp` provides opt-in Streamable HTTP as an
ASGI app. Run it at an explicitly configured HTTPS resource and set
the P24 audience to that resource URL. The server uses the caller's
existing OAuth access token and dispatches explicitly selected queries
through the normal app. Protected resources and prompts use explicit
registrations. `MCPClient` in `vector2.ai.mcp_client` takes exact
allowed endpoints, tool names and typed response contracts.

## Linux wheel (P44)

On x86-64 Linux with glibc 2.39 or later, install the matching CPython
3.15 wheel into a clean virtual environment. Use the wheel file created
by your build.

```sh
uv venv --python 3.15
uv pip install --offline ./vector2api-0.1.0-cp315-cp315-manylinux_2_39_x86_64.whl
```

The C23 header is installed at `native/include/vector2.h` under the
environment's `site-packages` directory. The C++26 wrapper is in the
same directory. `python -m vector2.cli.wheel PATH` checks the wheel
manifest and prints its SHA-256 checksum.

## Local release gate (P45)

Run the gate from the application project with Ruff, ty, Coverage.py,
pytest, uv and the native toolchain available. Supply the previous
Vector OpenAPI JSON, a source checkout for the native checks, and
two independently built wheels.

```sh
vector release check --app app.py --native-root ../vector2api \
  --previous-api releases/previous-openapi.json \
  --wheel releases/first/vector2api-0.1.0-cp315-cp315-manylinux_2_39_x86_64.whl \
  --rebuilt-wheel releases/rebuilt/vector2api-0.1.0-cp315-cp315-manylinux_2_39_x86_64.whl \
  --min-coverage 90 --sbom release-sbom.json
```

Choose your coverage floor and provide release TLS settings in the
project configuration. The gate checks the published operations and
their referenced schemas and security schemes. It accepts added
unrelated operations and documentation edits. Approve an exact
destructive migration revision with `--approve-migration SHA256`.
Supply `--licenses` with a JSON mapping of exact package PURLs to
reviewed SPDX expressions when locked package metadata is unavailable.
`--allow-license PURL` records a reviewed exception for that version.
The gate writes the SBOM only after all areas pass. It uses local
lockfiles and caches. Package vulnerability lookup remains a separate
`vector audit` command.

## Transport activity (P46)

Read the HTTP/3 connection count and the number of live network tasks
from the `Server` on its serving thread.

```python
async with app.serve(cert="cert.pem", key="key.pem") as server:
    connections, network_tasks = server.transport_activity()
```

The local Pulse dashboard shows both counts for current workers. The
network task count comes from the transport runtime. An app can
sample Python coroutine tasks separately with `asyncio.all_tasks()`.

## Document retrieval (P50)

Use a `Rag` provider for tenant-scoped document storage and search.
The embedder implements one async method. This example uses two
coordinates and fixed text to illustrate the API.

```python
from collections.abc import Sequence

from vector2 import App, Db, command, query, unit
from vector2.rag import Passage, Rag

class DemoEmbedder:
    async def embed(self, texts: Sequence[str]) -> Sequence[Sequence[float]]:
        return [[1.0, 0.0] if "apple" in text else [0.0, 1.0] for text in texts]

def retrieval(db: Db) -> Rag:
    return Rag(db, DemoEmbedder(), dimensions=2)

@unit
class Knowledge:
    rag: Rag

    @command(allow="knowledge:write")
    async def put(self, document: str, chunks: list[str]) -> None:
        await self.rag.put(document, chunks)

    @query(allow="knowledge:read")
    async def search(self, text: str) -> list[Passage]:
        return await self.rag.search(text, top_k=5)

app = App(Knowledge, provide=[retrieval])
```

Configure a PostgreSQL primary and caller authentication in the app.
Install pgvector for the server, then export and review the bundled
migration before applying it with your deployment role. `rag-deploy`
stands for a locally configured libpq service.

```sh
vector rag schema > reviewed-rag.sql
PGSERVICE=rag-deploy psql -X -v ON_ERROR_STOP=1 -f reviewed-rag.sql
```

Run the app with a role without superuser or `BYPASSRLS` privileges.
Grant it `USAGE` on `vector2_rag` and the table privileges it needs
for reads and writes. `put` replaces all chunks for that
document in one transaction. A passage returns its document ID, a
zero-based chunk index, text and cosine distance. Every RAG operation
requires a verified caller. PostgreSQL row policies also restrict SQL
to the tenant of the current RAG transaction. `unscoped()` leaves both
filters active.
Exact searches use at most 100 results. A document can contain 128
chunks and 1 MiB of text, with up to 16 KiB per chunk. Vectors must have
the configured size from 1 to 2,000 dimensions.

For an existing v1 installation, run `vector rag upgrade` and review the
SQL before applying it with the deployment role. Upgrade the schema
before starting the new app. Existing rows keep their tenants and are
assigned version 1 and the reserved source `legacy`. Their dates remain
unknown. The `put` API continues to replace legacy documents, advancing
their version and recording the database date.

Use versioned ingestion when a document has a configured source. Register
exact source IDs in app code and enforce source-specific access in the
operation that ingests documents. The store accepts only pre-split
`text/plain` chunks from those sources and performs no source fetching.

```python
from datetime import date

storage = Rag(db, embedder, dimensions=2, allowed_sources=("handbook",))
await storage.ingest(
    "returns", ["Items can be returned within 30 days."],
    source="handbook", version=3, dated=date(2026, 12, 22), media_type="text/plain",
)
context = await storage.context("When can I return an item?", token_budget=800, min_score=0.35)
```

These calls run inside an authenticated operation. Each document keeps
its original source, and an accepted version must be strictly newer.
The replacement updates the document and all its chunks in one
transaction. Citations identify the tenant, document, source, version,
date and zero-based chunk index. Replaced text is no longer stored.

Include `context.quoted_text` as untrusted data in a user message. Each
JSON line contains the passage and a one-based citation number into
`context.citations`. Keep the operation's permissions and tenant bound
to the authenticated caller. The context builder filters candidates by
cosine similarity, drops identical text and skips passages too large to
fit. It charges one estimated token per serialized UTF-8 byte, including
JSON escaping and the data header. Reserve the rest of the model input
limit for the conversation, tool definitions and message framing.

## Background jobs (P35)

```python
from vector2 import Db, command, job, job_id, unit

@unit
class Mails:
    db: Db

    @job(retries=5, deadline="30s", allow="mails:send")
    async def welcome(self, user_id: int) -> None:
        await send_welcome(user_id, idempotency_key=job_id())

    @job(every="1h")
    async def tidy(self) -> None:
        await tidy_mail()

@unit
class Accounts:
    mails: Mails

    @command(allow="mails:send")
    async def welcome(self, user_id: int) -> str:
        return await self.mails.welcome.later(user_id=user_id, after="10m")
```

`later()` returns a UUID string. Omit `after` to make a job immediately
eligible. PostgreSQL stores the job with the surrounding transaction, so
rolling it back also removes the enqueue. Generate, inspect and apply the
P21 migration for the queue before starting workers. Jobs run on the app
workers by default. A job does not create an HTTP route.

Arguments use the P06 supported types and a 64 KiB JSON limit. A job
cannot take a `Secret`. Read it through the unit's normal injection.
A worker with a different signature runs a saved job when its payload
passes the current strict schema. Adding an argument with a default lets
new workers run old payloads. Widening a type or constraint is compatible
with existing values that still pass validation. A missing required
argument, an unknown field at any depth, or an invalid value makes the
payload incompatible. An incompatible worker puts the job back for one
second without using a retry. After 15 minutes from the first observed
mismatch, it dead-letters the job with `E_JOB_SCHEMA_MISMATCH`. A malformed
payload with a matching signature goes straight to dead letters. Retry a
dead letter after deploying a compatible worker to run its original payload.
A saved job runs with its enqueuer's tenant and user ID.
The enqueue checks `allow` using the current caller's permissions.
Scheduled jobs have no caller and take no arguments. Maintenance work
can explicitly open the audited `unscoped()` context.

Delivery is at least once. The database work and completion mark commit
together under the same lease. A worker that loses that lease rolls back.
An expired lease counts as a failed attempt. When the retry budget is
exhausted, the job goes to dead letters with `E_JOB_CRASHED`. A graceful
shutdown returns a live lease to the queue without using a retry.
Calls outside PostgreSQL can run more than once, even with `outside()`.
Use the stable `job_id()` as an idempotency key for those calls.
For ordinary failures, `retries` counts additional attempts, and the
worker uses capped exponential backoff with jitter. A crash can repeat
the interrupted attempt. `concurrency` limits simultaneous attempts
of one job type per worker. Higher `priority` is claimed first among
eligible jobs. The deadline applies to each attempt.

Use `@job(cron="30 1 * * *", timezone="America/New_York")` for a five-field
cron schedule. Intervals align with the UTC epoch. Cron skips nonexistent
local times and schedules both instants in a repeated hour. When workers
miss multiple slots, they enqueue the oldest due slot once and advance
the cursor to the first future slot. A cursor and a unique schedule
time prevent workers from duplicating that enqueue. An app can register
up to 256 jobs.

`vector jobs run --workers 2` starts workers without HTTP. `vector jobs
list` and `vector jobs dead` show status without payloads or callers.
`vector jobs retry ID` requeues a dead job with the same ID.
`vector jobs retry-all NAME` requeues the dead letters already waiting for one
exact name from `vector jobs dead`. It preserves IDs and commits each batch
independently. Set `--batch-size` to 1 through 1,000 (default 100). In UAT or
release, pass `--confirm NAME` with the exact same name.
`vector jobs drop ID` removes an inactive job. Add `--confirm ID`
when changing a UAT or release queue. Dead-letter diagnostics contain
an error type, code and declared job name. PostgreSQL keeps the original
payload in a separate private table while the job can still be retried.

The optional `[jobs]` section sets `concurrency` (8),
`lease_seconds` (30), `poll_seconds` (0.25), `retry_base_seconds` (1)
and `retry_max_seconds` (300). Running jobs leave two of the app pool's
places for queue control and HTTP. The app needs a pool of at least three
connections. Background maintenance runs every 10 seconds. It deletes
up to 100 rows per statement and repeats for up to one second, yielding
the control place between statements. Set `finished_retention_days` (7),
`dead_retention_days` (30) and `idempotency_retention_days` (1).
The existing command idempotency window is 24 hours.

Inside `TestApp`, use `test.advance_jobs("10m")` to move its queue clock
and `await test.run_due_jobs()` to process due attempts without sleeping.

## Events and the transactional outbox (P36)

Put the event type in the publishing unit's public contract so listeners can
import the type without importing the implementation of that unit.

```python
from decimal import Decimal

from vector2 import command, event, job_id, listen, publish, unit


@event
class OrderPlaced:
    order_id: int
    total: Decimal


@unit
class Orders:
    publishes = (OrderPlaced,)

    @command(allow="orders:create")
    async def create(self, order_id: int, total: Decimal) -> str:
        return await publish(OrderPlaced(order_id, total))


@unit
class Receipts:
    @listen(OrderPlaced, retries=5, deadline="30s")
    async def send(self, placed: OrderPlaced) -> None:
        await send_receipt(placed.order_id, idempotency_key=job_id())
```

Publish from a command, job, listener or an async contract method of
the unit that declares the type in `publishes`. Inter-unit calls through
the default contract boundary retain the caller's tenant and event
lineage. Queries and streams can read live events. `publish()` returns
the event ID and enqueues one job per
registered listener in the same database transaction. Rollback discards the
event and all listener jobs. A retried command keeps only the successful
transaction's event. An event can have no listeners. Enable the P35 queue
tables through the reviewed database migration before running durable listeners.

A successful listener commits its database work exactly once per event. An
outside call can happen more than once. Use `job_id()` as a stable key for
one listener's work and `event_id()` to correlate listeners with the same
event. Each listener has its own retries, deadline and dead letter.
Delivery order is unspecified. Ordered delivery follows the Linux release.
The publisher's tenant and user ID follow
the event. An audited `unscoped()` block on the publisher does not remove
the listener's tenant scope. An event chain can reach depth 16.

Event payloads use P06 types and must fit in 64 KiB of JSON. `Secret` fields
are forbidden. Diagnostics show declaration names, error codes and timings.
Startup validates event names and rejects listeners for undeclared events.
An event field with a default lets new listeners consume waiting events
published before the field was added. Old listeners defer events that
include the new field, even when its value equals the default. Deploy
compatible listeners before publishing the expanded payload when possible.
Use a new event name when changing what an event means.
`vector explain`, `vector docs`, the project map, the dependency graph,
the dashboard and Guard show publisher and listener declarations. Pulse
records event spans.

Use `live_events(OrderPlaced, buffer=16)` for a bounded `Flow` in a stream.
Live delivery starts after commit and reaches readers in that worker
and tenant only. A full reader buffer drops new notifications without
delaying the publisher. Use `@listen` for durable processing.

By default each worker admits 64 live readers and each tenant can use up to
16 of those places across all users and event types. Public readers share one
tenant allowance. Configure the limits in `vector.toml` if needed.

```toml
[events]
live_readers = 64
live_readers_per_tenant = 16
```

Set `live_readers` between 2 and 1024 and keep `live_readers_per_tenant`
positive and below the worker limit. Starting a reader at capacity raises
`Overloaded`. Closing a reader or leaving its handler releases its place.

To relay events to a broker, pass an `EventRelay` implementation to
`App(..., relay=relay)`. The worker calls its async `send(event_id, event)`
method with at-least-once delivery semantics. Use the event ID to deduplicate
broker messages. Configure `[relay]` in `vector.toml` with `retries` (default
20), `deadline_seconds` (default 30 per attempt), and `concurrency` (default 1
per event type per worker, within the worker's overall job limit). Relay
retries use a jittered exponential delay starting at 30 seconds and capped at
5 minutes. The default budget covers at least an hour even if the broker
fails immediately. Existing relay rows adopt the configured retry budget
after a failed send, keeping the attempt count already recorded.

### Renaming a job or listener

Worker startup and `vector jobs list` report unregistered names with their
pending and running row counts. The CLI writes warnings to stderr and keeps
its JSON output on stdout. Rows stay available to workers that recognize
their names.

When renaming a job, add the old full unit and method name to its
`@job(aliases=("OldUnit.old_method",))` declaration. For a listener, use
`@listen(EventType, aliases=("OldUnit.old_method",))`. Omit the queue's
`Event.` prefix in the declaration. Keep the same payload contract and
meaning so the new handler can process the old work. New jobs use the new
name. Keep the alias until older workers stop enqueueing and the old rows
drain. For a scheduled rename, stop workers using the previous declaration
before starting the renamed schedule to avoid running both schedules.

In `TestApp`, inspect committed event IDs and names with `test.published_events()`
and run due listeners with `await test.run_due_jobs()`.

## Injection

Works since P07.

```python
async def database(settings: Settings) -> AsyncIterator[Db]:   # one for the app
    async with connect(settings.url) as db:
        yield db                                # what follows runs at shutdown

@provider(scope="request")
def cart(caller: Caller) -> Cart:               # a new one for every request
    return Cart(caller.tenant)

@unit
class Orders:
    db: Db                                      # by type, no constructor

    @command(path="/")
    async def create(self, cart: Inject[Cart], new: NewOrder) -> Order: ...

app = App(Orders, provide=[Settings(), database, cart])
```

- A provider is an object, a class without arguments, or a function that returns or yields. Functions may be async.
- Attributes with a default value are left alone.
- Scopes: `app` (shared, the default) and `request` (private to one request, made at most once for it). There is no `unit` scope: a unit has one instance, so its own attributes already are that.
- Resources open in the order of their needs, before the first request, and close in reverse order after the last one. If one fails to open, the others are closed: the error is raised at their `yield`, so clean up in a `with` block or in `finally`.
- Request resources close after the handler, also when the client leaves. They see the handler's error and must raise it again.
- A handler parameter says `Inject[...]`. Without it, a forgotten provider would turn a trusted value into one the client sends. Leaving it out for a provided type is a startup error.
- Errors at startup: missing provider, two providers of one type, request value in a shared object, circle (with path).
- `vector explain app.py` prints the units, routes, providers and start order. It starts nothing.
- Request context is never shared across requests. Config is immutable.
- Objects are passed by reference between units, never copied. A unit has one instance for all requests, so a handler must not store request data on `self`. `vector check` reports assignments to `self` inside handlers [P13].

## Contracts and names

- The route comes from the unit name and method name. Override is allowed but explicit.
- A unit's contract is the only thing others see: its queries, its commands, and methods with `@contract`, which have no route. Everything else is private to the unit (since P08).

```python
@unit
class Stock:
    levels: Levels                              # private

    @contract                                   # for other units, no route
    async def reserve(self, product: str, count: int) -> int: ...
```

- `self.stock.levels` in another unit raises `BoundaryError`, which names what is offered. A call through a contract costs the same as a direct call.
- A `@contract` method needs a type for every parameter and for its result, checked at startup. `vector explain` lists it.
- This keeps the architecture clean. It is not a security border: code in one process can always get around it.
- `App(..., boundaries=False)` turns it off for a small app.
- Reusable permissions: `allow="orders:create"` names a policy [P25].

## Errors

| Rule | Detail |
| --- | --- |
| Typed | Every error is a class with a code, e.g. `E_VALIDATION`, `E_NOT_FOUND`, `E_OVERLOAD` |
| Message | States what happened and how to fix it |
| Mapping | Code maps to HTTP status in one table in v2-core |
| Leaks | No stack trace or secret in a response outside dev flavor |
| Cancellation | `Cancelled` is not an error to log |

## Validation

Works since P06. Types drive it. Rust compiles a validator from the annotations at startup and checks a request before any Python runs.

```python
@dataclass
class NewOrder:
    customer: Annotated[str, MinLen(1), MaxLen(100)]
    lines: list[Line]                  # nested dataclasses
    due: date | None = None            # may be left out

@command(path="/")                     # POST /orders with a JSON body
async def create(self, caller: Caller, new: NewOrder) -> Order: ...
```

| Type | In JSON | Notes |
| --- | --- | --- |
| `int`, `float`, `bool`, `str` | the same | `1.0` is not an `int`. Text has at most 4096 characters unless `MaxLen` says more (up to 262144). `MaxLen` and `MinLen` count characters; a text is also at most 1 MiB of UTF-8 |
| `A \| B` (a union, in a body) | the same | Each JSON value is read by the one member of its kind: a number, text, `true`/`false`, a list or an object. `int \| str \| None` is fine. Two members of one kind stop the app at startup, with what to write instead: `int \| float` (write `float`), `date \| str` (write `str`). Not allowed in a path or query value |
| `date`, `datetime` | `"2026-12-20"`, `"2026-12-20T10:00:00Z"` | A `datetime` always needs an offset, in and out |
| `UUID`, `Decimal` | text | `Decimal` as text loses no digit. Use it for money |
| `Enum`, `Literal` | the value | All values are text, or all are whole numbers |
| `list[T]` | list | At most 1000 items unless `MaxLen` says more |
| `T \| None` | `null` allowed | A field may be left out only when it has a default |
| dataclass | object | Unknown and repeated fields are refused |

- One parameter of a command may be a dataclass or a list. It is the body. The others come from the path and the query string.
- Rules that need two fields go into `__post_init__`. Raise `Invalid("...")` there and the client gets a 400. Any other error is a bug and gives a 500.
- The body needs `content-type: application/json`, otherwise the answer is 415.

Every error has one shape. `fields` lists up to 20 problems and never repeats a value that was sent:

```json
{"error":{"code":"E_VALIDATION","message":"the request is not valid",
  "fields":[{"in":"body","field":"lines[0].quantity","message":"must be at least 1"}]}}
```

## Config and context access

Typed settings are injected like any resource. A field of the type `Secret` comes from the vault, never from `os.environ`. See [09](09-config-security.md).

## Running

```python
if __name__ == "__main__":
    app.run(port=8443, cert="cert.pem", key="key.pem", workers=4)   # or `vector run`, see 09
```

- With `workers` above 1 the program file runs once more in every worker, so everything before `run` must be safe to repeat.
- Workers share nothing. Keep common state in the database. How it works: [05 section 11](05-engine.md).
- In tests use `async with app.serve(...)`. It runs in the current process.

## Reading related rows (P22, built)

The first lookup of a `Ref` can fetch the other customers in the same result.
For independent keys, start the reads together in `scope()`.

```python
orders = await self.db.all(query(Order).newest().limit(100))
customers = [await self.db.get(Customer, row.customer_id) for row in orders]
latest = await self.db.find(Customer, customer_id, fresh=True)
products = await self.db.all(query(Product).where(Product.active == True), cache="30s")
```

`fresh=True` bypasses remembered rows in this request. An explicit `cache=` allows
reuse across requests for the same tenant and user on this worker. Public
routes share a separate space. Concurrent misses for the same key share a
single load. The worker cache also serves `@cached` methods.
Avoid caching data that must immediately reflect writes by other processes.

Use a replica only where slightly older results are acceptable.

```python
@unit
class Reports:
    db: Db
    recent = query(Order, replica=True).newest().page(50)

    @query(replica=True)
    async def total(self) -> int:
        return await self.db.count(Order)
```

Leave out `replica=True` when a client must see a recent save. A replica route cannot
use `cache=`. Commands, transactions, locks and handwritten SQL use the primary.

## Cached methods (P37)

```python
from decimal import Decimal

from vector2 import Db, cached, command, invalidate, unit

@unit
class Products:
    db: Db

    @cached(ttl="5m", tags=("products",))
    async def price(self, product_id: int) -> Decimal:
        product = await self.db.get(Product, product_id)
        return product.price

    @command(allow="products:write")
    async def change(self, product_id: int, price: Decimal) -> None:
        product = await self.db.get(Product, product_id)
        await self.db.update(product, price=price)
        await invalidate("products")
```

`@cached` makes an async method available through its unit's contract. Add
`@query` if it also needs an HTTP route. Annotate named parameters and the
return type with schema-supported types. `None` can be cached and `Secret`
is rejected. Callers can mutate their returned values independently.

The default `share="user"` isolates each tenant and user. Use
`share="tenant"` only when every eligible user of one tenant can share
the same answer. Use `share="public"` for data a public route can return,
and add `public=True` if the method also has `@query`. The `allow` option
and a stacked query's `allow` are checked on each call, including hits.
Tenant-shared loads have the caller's tenant and permissions, with an
empty user ID. Put user-specific authorization in the calling operation.
Keep cached methods read-only. Calls without a suitable caller, calls in
`unscoped()` and calls in an active database transaction bypass the cache.

Concurrent misses for a key share one load with a separate deadline. Each
caller keeps its deadline, and cancelling one caller leaves the load running
for the others. Errors leave the entry empty so the next call can try again.
The shared worker cache starts with 256 entries and 8 MiB. A value can use up
to 1 MiB, a method's serialized arguments up to 64 KiB, and a declaration
up to 32 tags. At most 128 loads and 4,096 waiters can run per worker, with
2,048 waiters per key. A load has a 30-second deadline. Entries expire at
90–100% of the declared TTL. The default maximum TTL is five minutes.
Database-backed apps can tune the entry count, byte budget and maximum TTL
through `[database]`.

`await invalidate("products")` applies to the current app's worker cache.
In a transaction it takes effect after commit, including when the result of
commit is uncertain. A rollback preserves cached values. Invalidation clears
matching entries and invalidates matching loads already running. Multiple
tags can be passed to one call. Tags are static declarations. Keep secrets,
caller data, and application values out of tag names.

Each worker has its own cache. A write on another worker or by an external
process can leave a value stale for its remaining TTL. A load already
running when the write happens can also publish its earlier result. In that
case the bound is the remaining load time (up to 30 seconds) plus its TTL.
Workers use TTL expiry for cross-worker freshness and open no PostgreSQL
notification connection. Use `test.clear_cache()` and
`test.advance_cache("5m")` inside a running `TestApp` to clear entries or
move the cache clock.

## Hot path rules for handlers

- Do not block. Blocking calls go to `@on(blocking)`, calculations to `@on(cpu)`. Blocking the main loop is reported with its line of code ([06](06-coroutines.md)).
- Return a typed value. Rust serializes it.
- Every async handler is a real asyncio Task, so asyncio libraries work without any setting ([05](05-engine.md)).
- A plain `def` handler is the fastest form. It must not wait for anything.

## Decisions kept from the notes

| Idea | Decision |
| --- | --- |
| "Modern annotations", not long `@capability(...)` blocks | Short decorators: `@query`, `@command(allow=...)` |
| Named contracts | Unit contracts, P08 |
| `ctx.x` namespaces | Dropped for injection by type. Fewer strings, better checks |
| `@Thread.auto` | Replaced by `@on(cpu)` and `@on(blocking)` [P09] |
