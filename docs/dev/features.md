# 🧩 All features

One page that shows what Vector2API has, with a short sample of each part. The guides explain the details.

- A test runs the samples on this page (`tests/test_feature_samples.py`). Samples that need an outside service are only built.
- A sample that has routes is followed by its calls: `METHOD path -> status answer`. `token=` is the bearer token, `body=` the JSON body. `"..."` stands for a value that changes, or a long document.
- A sample with tables needs them to exist: `vector db migrate` for PostgreSQL, or `db.create_tables(...)`. See [Data](data.md).
- **Experimental** parts may change in a minor version. See [What stays the same](stability.md#experimental).

## 📋 The list

| Group | Feature | What it does | Guide |
| --- | --- | --- | --- |
| Apps and routes | Units and routes | Classes with `@query`, `@command`, `@stream` | [Units and routes](routing-and-web.md#-units-and-routes) |
| | QUERY method | A read that takes a JSON body | [Reads with a body](routing-and-web.md#-reads-with-a-body-query) |
| | Dependency injection | Fields and constructors are filled by type | [First example](dependency-injection.md#-the-first-example-open-use-close) |
| | Contracts between units | `@contract` methods for other units | [Project shapes](project-shapes.md#-the-borders) |
| | Raw routes and replies | Own status, headers and body | [Classes, never a dict](routing-and-web.md#-bodies-and-answers-are-classes-never-a-dict) |
| | Middleware, versions, cache, limits | `before`, `after`, `@versioned`, `@cached`, `Rate` | [Versions and caching](routing-and-web.md#-versions-and-caching) |
| | API document | `GET /openapi.json` and exports | [API document](routing-and-web.md#-api-document-openapijson) |
| | ETag | 304 for an answer that did not change | [Web](routing-and-web.md) |
| | Client address | `ClientAddress`, also behind a trusted proxy | [Client address](routing-and-web.md#-the-clients-address) |
| | Overload limits | `Limits`, `AdaptiveLimit`, limits per tenant | [Limits](routing-and-web.md#-limits) |
| | Idempotency keys | `@command(idempotent=True)` runs a repeated request once | [Units and routes](routing-and-web.md#-units-and-routes) |
| | Project shapes | `monolith`, `modular`, `services`, and checks of the borders | [Project shapes](project-shapes.md) |
| Checks of input | Typed bodies and values | Checked before your code runs | [Field rules](routing-and-web.md#-field-rules) |
| | Error answers | `NotFound`, `Conflict`, and RFC 9457 form | [Error responses](routing-and-web.md#error-responses) |
| Database | Models, `Db`, `Repo` | PostgreSQL, SQLite, MySQL, MongoDB, Neo4j | [Databases](data.md#-databases) |
| | Routes without Python | Reads and writes that Rust answers (PostgreSQL) | [Routes without Python](data.md#-routes-without-python) |
| | Sums, pages, search | `db.group`, `db.page`, `search` | [Sums, pages, search](data.md#-sums-pages-saves-search-secrets) |
| | Rows with children | `db.load` | [A row with its children](data.md#a-row-with-its-children-load) |
| | Many rows | `add_all`, `set_many`, `save_by`, `counts` | [Many rows in one update](data.md#many-rows-in-one-update) |
| | Read replicas | `replica=True` on a query (PostgreSQL) | [Databases](data.md#-databases) |
| | PostGIS | Geometry types and queries (`vector2.geo`) | [Protocols](protocols.md) |
| | Tenants, versions, soft delete | One tenant never sees another | [Tenants](data.md#-tenants) |
| | Encrypted fields | `Encrypted()` | [Encrypted fields](data.md#encrypted-fields) |
| | Audit log | A hash chain per tenant | [Audit log](data.md#-audit-log) |
| | Migrations | `vector db ...` (PostgreSQL) | [Data](data.md) |
| Access and login | Roles and rules | Permissions, row rules | [Rules](access.md#rules) |
| | Login | Sign-up, tokens, cookies, API keys | [One file](login.md#one-file) |
| | Two-step login, passkeys, reset | TOTP, passkeys, forgot password | [Passkeys](login.md#passkeys) |
| | Other token providers | `[auth]` with OpenID Connect keys | [The main sections](config.md#-the-main-sections) |
| | Stored roles | Admins add roles while the app runs | [Stored roles](access.md#roles-that-admins-add-while-the-app-runs) |
| | AuthZEN | Ask an outside policy server (`vector2.authz.authzen`) | [AuthZEN](protocols.md#-authzen) |
| Background work | Jobs and schedules | A durable queue (PostgreSQL) | [Background](background.md) |
| | Events and brokers | `publish`, `@listen`, Redis, Kafka and more | [Events and brokers](background.md#-events-and-brokers) |
| | Sagas, outgoing webhooks, batches | Steps with undo, signed calls | [Sagas](background.md#-sagas) |
| | Leases | One holder of a lock at a time | [Leases](background.md#-leases) |
| | Flow and scopes | `Flow`, `StateFlow`, `SharedFlow`, `scope` | [Operators](coroutines-and-flow.md#operators) |
| | Pools and breaker | Slow work and failing services | No guide page yet |
| Real time | Streams | NDJSON and server-sent events | [Streams to clients](coroutines-and-flow.md#streams-to-clients) |
| | WebSocket, WebTransport | The same routes over one connection | [WebSocket and gRPC](routing-and-web.md#-websocket-and-grpc) |
| | Live events and rooms | `live_events` of the caller's tenant | [Events](background.md#-events-and-brokers) |
| Files and services | Storage | Local, S3, GCS, Azure, share links | [Configuration](storage.md) |
| | Uploads, WebDAV, tus, FTP, SFTP | Files in and out | [Resumable uploads](storage.md) |
| | CSV | Typed import and export | [CSV](integrations.md#csv) |
| | Incoming webhooks | Stripe, GitHub, HMAC | [Incoming webhooks](integrations.md#incoming-webhooks) |
| | Personal data | Export and erase of a person | [A person's data](integrations.md#a-persons-data) |
| | SMS and push | Twilio, Firebase | [SMS and push](integrations.md#sms-and-push) |
| | Mail | SMTP out and signed mail in (`vector2.mail`) | No guide page yet |
| | Web helpers | CORS, sessions, compression, outgoing HTTP, static files, health, metrics | [Web](routing-and-web.md#-cors) |
| AI and agents | RAG and CAG | Answers from your documents | [Answers from documents](ai-and-mcp.md#-answers-from-documents-rag-and-cag) |
| | Model gateway | Quotas, usage, redaction | [AI gateway](ai-and-mcp.md#-model-calls-the-ai-gateway) |
| | Agents | Tool lists, approvals, audit | [Agent routes](ai-and-mcp.md#-agent-routes-approvals-and-the-audit-log) |
| | Memory, history, evals, sandbox | Tools for agent apps | [Agent memory](ai-and-mcp.md#-agent-memory) |
| | Remote tools | Call MCP, A2A and UTCP servers | [Connect to other AI services](protocols.md#-connect-to-other-ai-services) |
| | LangChain and LangGraph | Models of the gateway, graph streams with `agent_flow` | [AI gateway](ai-and-mcp.md#-model-calls-the-ai-gateway) |
| | Code knowledge for agents | `find_code`, `who_uses`, `vector decision`, task limits | [What the agent knows](ai-and-mcp.md#-what-the-agent-knows-about-your-code) |
| | MCP and Guard | Coding agents use your app, you decide what they may do | [Connect a coding agent](ai-and-mcp.md#-connect-a-coding-agent) |
| Protocols | HTTP/3, HTTP/2, HTTP/1.1 | The same routes | [Other protocols](getting-started.md#other-protocols) |
| | gRPC, GraphQL | Switches in `vector.toml` | [gRPC and GraphQL](protocols.md#-grpc-and-graphql) |
| | CloudEvents, AsyncAPI, OpenTelemetry | Event and trace formats | [CloudEvents](protocols.md) |
| | A2A, AG-UI, A2UI, JSON-RPC, UTCP, OASF, NLWeb | **Experimental** | [JSON-RPC](protocols.md#-json-rpc) |
| | MQTT 5, OGC API Features | **Experimental** | [MQTT](protocols.md) |
| | Paid routes (x402, AP2) | **Experimental** | [Charge an operation](payments.md#-charge-an-operation) |
| Tests and tools | Test helpers | `TestApp`, `app_test`, `Fake` | [Test classes](testing.md#-test-classes-with-injection) |
| | Fuzz and query counts | `vector test --fuzz`, `TestApp.queries`, `vector dev --sql` | [Testing](testing.md) |
| | Pulse, dashboard, profiler | `vector pulse`, `vector dashboard`, `vector profile` | [Observe and profile](cli.md#-observe-and-profile) |
| | Native extensions | C23, C++26 and Rust SDK (`NativeExtension`) | No guide page yet |
| | CLI | `new`, `dev`, `check`, `explain`, `test`, `add` | [CLI](cli.md) |
| | VS Code | Extension and Vector Studio | [VS Code](vscode.md) |
| Running it | Config and secrets | `vector.toml`, flavors, vault, flags | [Secrets and the vault](config.md#-secrets-and-the-vault) |
| | Native server, Docker | `vector build --native`, `vector new --docker` | [Docker](routing-and-web.md#-docker) |

## 🌐 Apps and routes

A unit is a class. A body and an answer are dataclasses or `Model` classes, never a dict.

<!-- sample: routes -->
```python
from dataclasses import dataclass

from vector2 import App, NotFound, command, query, unit


@dataclass
class NewTask:
    title: str


@dataclass
class Task:
    id: int
    title: str


@unit
class Tasks:
    @query(path="/{id}", public=True)
    async def one(self, id: int) -> Task:
        if id != 1:
            raise NotFound("no such task")
        return Task(1, "Milk")

    @command(path="/", public=True)
    async def add(self, body: NewTask) -> Task:
        return Task(2, body.title)


app = App(Tasks)
```

<!-- calls: routes -->
```text
GET /tasks/1                          -> 200 {"id": 1, "title": "Milk"}
GET /tasks/5                          -> 404 {"error": {"code": "E_NOT_FOUND", "message": "no such task"}}
POST /tasks body={"title": "Bread"}   -> 200 {"id": 2, "title": "Bread"}
GET /openapi.json                     -> 200 "..."
```

A unit gets what it needs by type, as a field. A `@provider` class can take it in its constructor.

<!-- sample: wiring -->
```python
from vector2 import App, contract, provider, query, unit


@provider
class Prices:
    def of(self, product: str) -> int:
        return 2 if product == "pen" else 5

@provider
class Till:
    def __init__(self, prices: Prices):
        self.prices = prices

@unit
class Stock:
    @contract
    def left(self, product: str) -> int:
        return 7

@unit
class Shop:
    till: Till
    stock: Stock             # another unit: only its queries, commands and contracts

    @query(public=True)
    def offer(self, product: str) -> str:
        return f"{self.till.prices.of(product)} each, {self.stock.left(product)} left"

app = App(Shop, Stock)
```

<!-- calls: wiring -->
```text
GET /shop/offer?product=pen -> 200 "2 each, 7 left"
```

Streams send items one by one. A raw route gets the bytes of the request.

<!-- sample: answers -->
```python
from collections.abc import AsyncIterator

from vector2 import App, Reply, Request, raw, stream, unit


@unit
class Feed:
    @stream(public=True)
    async def count(self, upto: int = 3) -> AsyncIterator[int]:
        for n in range(1, upto + 1):
            yield n

    @raw("POST", "/echo", public=True)
    async def echo(self, request: Request) -> Reply:
        kind = (("content-type", "text/plain"),)
        return Reply(201, kind, request.body)


app = App(Feed)
```

<!-- calls: answers -->
```text
GET /feed/count?upto=3         -> 200 lines [1, 2, 3]
POST /feed/echo text="hello"   -> 201 text "hello"
```

One route can have a version, a cache, a rate and a check before it runs. See [Middleware](routing-and-web.md#-middleware) and [Route admission](routing-and-web.md#route-admission).

<!-- sample: options -->
```python
from vector2 import App, Call, Rate, before, cached, query, unit, versioned


async def note_call(call: Call) -> None:
    ...                                  # runs before the method


@versioned(2)                            # the path starts with /v2
@unit
class Report:
    runs = 0

    @before(note_call)
    @cached(ttl="30s", share="public")
    @query(public=True, rate=Rate(100, per="minute"))
    async def total(self) -> int:
        self.runs += 1
        return self.runs


app = App(Report)
```

<!-- calls: options -->
```text
GET /v2/report/total -> 200 1
GET /v2/report/total -> 200 1
```

## ✅ Checks of input

The engine checks values before your code runs. A wrong value gets 400.

<!-- sample: checks -->
```python
from dataclasses import dataclass
from typing import Annotated, Literal

from vector2 import App, Email, MaxLen, MinLen, Pattern, Range, command, unit


@dataclass
class Signup:
    email: Email
    name: Annotated[str, MinLen(2), MaxLen(40)]
    age: Annotated[int, Range(13, 120)]
    plan: Literal["free", "pro"] = "free"
    code: Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")] = "ABC-1"


@unit
class Users:
    @command(path="/", public=True)
    async def add(self, body: Signup) -> Signup:
        return body


app = App(Users)
```

<!-- calls: checks -->
```text
POST /users body={"email": "ann@example.com", "name": "Ann", "age": 30} -> 200 {"email": "ann@example.com", "name": "Ann", "age": 30, "plan": "free", "code": "ABC-1"}
POST /users body={"email": "ann@example.com", "name": "Ann", "age": 5}  -> 400 {"error": {"code": "E_VALIDATION", "message": "the request is not valid", "fields": [{"in": "body", "field": "age", "message": "must be at least 13"}]}}
POST /users body={"email": "not-mail", "name": "Ann", "age": 30}        -> 400 {"error": {"code": "E_VALIDATION", "message": "the request is not valid", "fields": [{"in": "body", "field": "email", "message": "must be an e-mail address"}]}}
```

Raise `NotFound`, `Conflict`, `Invalid`, `Forbidden` or `Unavailable` for an error answer.

## 🗄️ Database

The same code runs on every database. Choose it in `vector.toml`. The samples here use SQLite, which needs no server. PostgreSQL is the default.

<!-- config: rows totals children tenants files -->
```toml
[database]
kind = "sqlite"
name = "shop.db"
```

A model is a table. `Db` and `Repo` read and write it.

<!-- sample: rows -->
```python
from dataclasses import dataclass

from vector2 import App, Db, Model, Page, Repo, Select, command, key, query, unit


class Task(Model):
    id: int = key()
    title: str


@dataclass
class NewTask:
    title: str


@unit
class Tasks:
    db: Db
    tasks: Repo[Task]

    @command(path="/", public=True)
    async def add(self, body: NewTask) -> Task:
        return await self.tasks.add(Task(title=body.title))

    @query(path="/", public=True)
    async def pages(self, after: str | None = None) -> Page[Task]:
        return await self.db.page(Select(Task).order(Task.id.asc()), size=1, after=after)

    @query(path="/find", public=True)
    async def find(self, word: str) -> list[Task]:
        return await self.db.all(Select(Task).where(Task.title.icontains(word)))


app = App(Tasks)
```

<!-- calls: rows -->
```text
POST /tasks body={"title": "Milk"}    -> 200 {"id": 1, "title": "Milk"}
POST /tasks body={"title": "Bread"}   -> 200 {"id": 2, "title": "Bread"}
GET /tasks/find?word=BRE              -> 200 [{"id": 2, "title": "Bread"}]
GET /tasks                            -> 200 {"items": [{"id": 1, "title": "Milk"}], "next": "...", "total": 2}
```

Sums and groups need one class that says what you want.

<!-- sample: totals -->
```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Db, Model, Select, command, key, query, unit
from vector2.data.group import CountRows, Sum


class Sale(Model):
    id: int = key()
    city: str
    amount: int


@dataclass
class ByCity:
    city: str
    sales: Annotated[int, CountRows()]
    amount: Annotated[int, Sum(Sale.amount)]


@unit
class Sales:
    db: Db

    @command(path="/", public=True)
    async def add(self, city: str, amount: int) -> Sale:
        return await self.db.add(Sale(city=city, amount=amount))

    @query(public=True)
    async def cities(self) -> list[ByCity]:
        return await self.db.group(ByCity, Select(Sale))


app = App(Sales)
```

<!-- calls: totals -->
```text
POST /sales?city=Pune&amount=4   -> 200 {"id": 1, "city": "Pune", "amount": 4}
POST /sales?city=Pune&amount=6   -> 200 {"id": 2, "city": "Pune", "amount": 6}
GET /sales/cities                -> 200 [{"city": "Pune", "sales": 2, "amount": 10}]
```

`db.load` reads a row with its children in one call. A transaction keeps the writes together.

<!-- sample: children -->
```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Children, Db, Model, Ref, command, key, unit


class Order(Model):
    id: int = key()

class Line(Model):
    id: int = key()
    order_id: Annotated[int, Ref(Order)]
    amount: int

@dataclass
class OrderFull:
    id: int
    amounts: Annotated[list[int], Children(Line.order_id, only=Line.amount)]

@unit
class Orders:
    db: Db

    @command(path="/", public=True)
    async def create(self, first: int, second: int) -> OrderFull:
        async with self.db.transaction():
            order = await self.db.add(Order())
            await self.db.add_all([Line(order_id=order.id, amount=n) for n in (first, second)])
        return await self.db.load(OrderFull, order.id)

app = App(Orders)
```

<!-- calls: children -->
```text
POST /orders?first=3&second=4 -> 200 {"id": 1, "amounts": [3, 4]}
```

With `tenant=True` each caller sees the rows of its own tenant. `version()` stops lost updates. `Deleted` keeps deleted rows.

<!-- sample: tenants -->
```python
from vector2 import App, Caller, Db, Deleted, Model, Select, command, key, query, unit, version


class Note(Model, tenant=True):
    id: int = key()
    tenant_id: str
    text: str
    edition: int = version()
    deleted_at: Deleted = None


@unit
class Notes:
    db: Db

    @command(path="/", allow="notes")
    async def add(self, text: str) -> Note:
        return await self.db.add(Note(text=text))

    @query(path="/", allow="notes")
    async def all(self) -> list[Note]:
        return await self.db.all(Select(Note))


app = App(Notes, tokens={"ann": Caller("acme", "ann", ("notes",)),
                         "bob": Caller("globex", "bob", ("notes",))})
```

`tokens=` is for dev and tests. For real users see [Login](login.md) or `[auth]` in [Config](config.md).

<!-- calls: tenants -->
```text
POST /notes?text=hi token=ann  -> 200 {"id": 1, "tenant_id": "acme", "text": "hi", "edition": 1, "deleted_at": null}
GET /notes token=bob           -> 200 []
GET /notes                     -> 401 {"error": {"code": "E_UNAUTHORIZED", "message": "send one valid bearer token"}}
```

On PostgreSQL, a query can be a route with no Python at all. [Routes without Python](data.md#-routes-without-python) has the limits.

<!-- config: native jobs events -->
```toml
[database]
name = "shop"
user = "app"
```

<!-- sample: native -->
```python
from vector2 import App, Model, key, query, unit


class Task(Model):
    id: int = key()
    title: str
    done: bool = False


@unit
class Tasks:
    recent = query(Task, public=True).newest().page(20)   # GET    /tasks/recent
    one = query(Task, public=True).get()                  # GET    /tasks/{id}
    create = query(Task, public=True).create(Task.title)  # POST   /tasks
    change = query(Task, public=True).update(Task.done)   # PATCH  /tasks/{id}


app = App(Tasks)
```

<!-- calls: native -->
```text
POST /tasks body={"title": "Milk"}  -> 200 {"id": 1, "title": "Milk", "done": false}
PATCH /tasks/1 body={"done": true}  -> 200 {"id": 1, "title": "Milk", "done": true}
GET /tasks/recent                   -> 200 {"rows": [{"id": 1, "title": "Milk", "done": true}], "next_cursor": null}
```

## 🔐 Access and login

Routes name a permission. Roles give permissions. A rule looks at the values. See [Roles and rules](access.md), also for rules that hide rows.

<!-- sample: roles -->
```python
from dataclasses import dataclass

from vector2 import Access, App, Caller, Can, Role, command, provider, rule, unit


@dataclass
class Refund:
    amount: int

class OrderCan(Can):
    REFUND = "orders:refund"

class Admin(Role):
    can = OrderCan.REFUND

@rule(OrderCan.REFUND)
class SmallRefunds:
    def allow(self, body: Refund) -> bool:
        return body.amount <= 100

@provider
def access() -> Access:
    return Access(roles=[Admin], rules=[SmallRefunds])

@unit
class Orders:
    @command(path="/refund", allow=OrderCan.REFUND)
    async def refund(self, body: Refund) -> Refund:
        return body

app = App(Orders, tokens={"eve": Caller("acme", "eve", ("admin",)),
                          "ann": Caller("acme", "ann")})
```

<!-- calls: roles -->
```text
POST /orders/refund token=eve body={"amount": 50}   -> 200 {"amount": 50}
POST /orders/refund token=eve body={"amount": 500}  -> 403 {"error": {"code": "E_FORBIDDEN", "message": "you may not do this"}}
POST /orders/refund token=ann body={"amount": 50}   -> 403 {"error": {"code": "E_FORBIDDEN", "message": "request the permission required for this operation"}}
```

The ready login keeps accounts in your database. It signs tokens with a key: `python -m vector2.login.new_key` makes one and `vector secrets set login.key` stores it. In dev the app makes a key for the run.

For its tables use `vector db migrate` on PostgreSQL. On other databases, such as SQLite here, use `db.create_tables(*MODELS)` with `MODELS` of `vector2.login.stored`.

<!-- config: login -->
```toml
[database]
kind = "sqlite"
name = "shop.db"
```

<!-- sample: login -->
```python
from vector2 import SIGNED_IN, App, Caller, provider, query, unit
from vector2.login import Login, SignIn


@provider
def login() -> Login:
    return Login(sign_up=True, tenant="acme", api_keys=True)


@unit
class Me:
    @query(path="/", allow=SIGNED_IN)
    def who(self, caller: Caller) -> str:
        return caller.tenant


app = App(Me, SignIn, provide=[login])
```

<!-- calls: login -->
```text
GET /me                  -> 401 {"error": {"code": "E_UNAUTHORIZED", "message": "send one valid bearer token"}}
POST /auth/sign-up body={"username": "ann", "password": "correct horse battery"} -> 200 {"expires_in": 900, "access_token": "...", "refresh_token": "..."}
GET /me token=$access_token -> 200 "acme"
```

For two-step login, passkeys and forgotten passwords, add `TwoStepSignIn`, `PasskeySignIn` or `PasswordReset`. See [Login](login.md#two-step-login).

## ⏱️ Background work

A job runs after the request, in a queue that survives a restart. Jobs need PostgreSQL. Run workers with `vector jobs run`.

<!-- sample: jobs -->
```python
from vector2 import App, Db, Model, Select, command, job, key, query, unit


class Sent(Model):
    id: int = key()
    order_id: int


@unit
class Orders:
    db: Db

    @job(retries=3, deadline="30s")
    async def send_receipt(self, order_id: int) -> None:
        await self.db.add(Sent(order_id=order_id))

    @command(path="/{id}/receipt", public=True)
    async def receipt(self, id: int) -> str:
        return await self.send_receipt.later(id)        # the job ID

    @query(public=True)
    async def sent(self) -> list[Sent]:
        return await self.db.all(Select(Sent))


app = App(Orders)
```

<!-- calls: jobs -->
```text
POST /orders/7/receipt -> 200 "..."
run_due_jobs           -> 1
GET /orders/sent       -> 200 [{"id": 1, "order_id": 7}]
```

`@job(cron="0 2 * * *")` or `@job(every="5m")` runs on a schedule. See [Schedules](background.md).

An event is a fact. Each listener gets it, after the command commits. `@listen` needs PostgreSQL.

<!-- sample: events -->
```python
from vector2 import App, Db, Model, Select, command, event, key, listen, publish, query, unit


@event
class Placed:
    order_id: int

class Booked(Model):
    id: int = key()
    order_id: int

@unit
class Shop:
    publishes = (Placed,)

    @command(path="/{id}", public=True)
    async def place(self, id: int) -> str:
        return await publish(Placed(id))

@unit
class Accounting:
    db: Db

    @listen(Placed)
    async def book(self, order: Placed) -> None:
        await self.db.add(Booked(order_id=order.order_id))

    @query(public=True)
    async def booked(self) -> list[Booked]:
        return await self.db.all(Select(Booked))

app = App(Shop, Accounting)
```

<!-- calls: events -->
```text
POST /shop/7            -> 200 "..."
run_due_jobs            -> 1
GET /accounting/booked  -> 200 [{"id": 1, "order_id": 7}]
```

Sagas (steps with undo), outgoing webhooks and brokers are in [Background](background.md).

A `Flow` is a stream of values with operators, much like Kotlin's. It lives in one process.

<!-- sample: flows -->
```python
import asyncio

from vector2 import Flow, StateFlow


async def numbers():
    for n in range(5):
        yield n


async def main() -> None:
    even = await Flow(numbers).filter(lambda n: n % 2 == 0).map(lambda n: n * 2).collect()
    assert even == [0, 4, 8]

    page = StateFlow("home")          # one value and its changes
    page.update(lambda name: name.upper())
    assert page.value == "HOME"


asyncio.run(main())
```

A scope waits for its tasks. A pool runs slow plain functions. A breaker stops calls to a service that keeps failing.

<!-- sample: scopes -->
```python
import asyncio

from vector2 import Breaker, Pool, on, scope

reports = Pool("reports", size=2, queue=20)
payments = Breaker("payments", timeout="2s", limit=20)


@on(reports)                       # runs in a thread of the pool
def build_report(rows: int) -> int:
    return rows * 2


async def pay() -> str:
    async with payments.call():
        return "paid"


async def main() -> None:
    async with scope() as s:
        report = s.start(build_report(21))
        receipt = s.start(pay())
    assert (report.value, receipt.value) == (42, "paid")


asyncio.run(main())
```

## 📡 Real time

A `@stream` route sends JSON lines, or server-sent events when the client asks for `text/event-stream`. A route that returns a `SharedFlow` sends each item to every listener.

<!-- sample: live -->
```python
from vector2 import App, SharedFlow, command, stream, unit


@unit
class News:
    def __init__(self):
        self.items: SharedFlow[str] = SharedFlow(replay=10)

    @command(path="/", public=True)
    async def post(self, text: str) -> None:
        await self.items.emit(text)

    @command(path="/close", public=True)
    async def close(self) -> None:
        self.items.close()                  # listeners end after what they hold

    @stream(public=True)
    def feed(self) -> SharedFlow[str]:
        return self.items


app = App(News)
```

The feed stays open. `&` means that the call runs while the next one is made.

<!-- calls: live -->
```text
POST /news?text=hello   -> 200 null
GET /news/feed &        -> 200 lines ["hello"]
POST /news/close        -> 200 null
```

A WebSocket client connects to the path of one route. Each message it sends is one call of that route. Name the websites that may connect:

<!-- config: routes -->
```toml
[server]
http_tcp = true
websocket_origins = ["https://shop.example.com"]
```

WebSocket and WebTransport need one worker. See [Flows and streams](coroutines-and-flow.md#streams-to-clients).

## 📦 Files and services

`Storage` keeps files, on the local disk or in S3, GCS or Azure. Each tenant has its own folder. Today a unit that uses `Storage` must also use `Db`, else its routes answer 403.

<!-- sample: files -->
```python
from dataclasses import dataclass

from vector2 import App, Caller, Db, Model, Storage, command, key, query, unit


@dataclass
class Note:
    text: str

class Upload(Model):
    id: int = key()
    path: str

@unit
class Notes:
    db: Db
    storage: Storage

    @command(path="/", allow="files")
    async def save(self, body: Note) -> Upload:
        ref = await self.storage.put("notes/first.txt", body.text.encode())
        return await self.db.add(Upload(path=ref.path))

    @query(path="/", allow="files")
    async def read(self) -> Note:
        ref = (await self.storage.list_files("notes"))[0]
        return Note((await self.storage.get(ref)).decode())


app = App(Notes, tokens={"ann": Caller("acme", "ann", ("files",))})
```

<!-- calls: files -->
```text
POST /notes token=ann body={"text": "hi"}  -> 200 {"id": 1, "path": "notes/first.txt"}
GET /notes token=ann                       -> 200 {"text": "hi"}
```

For a cloud store, change the settings only, and set the keys with `vector secrets set`:

<!-- config: cloud -->
```toml
[storage]
provider = "s3"                 # or "gcs", "azure"
bucket = "shop-files"
region = "eu-central-1"
```

`[files]` adds ready routes for WebDAV, resumable uploads (tus) and download links. Each is off until you turn it on. They need a caller with a token.

<!-- config: dav -->
```toml
[files]
webdav = true               # under /dav
resumable = true            # under /uploads
links = true                # signed links; needs: vector secrets set storage.signing_key
```

CSV goes in and out with typed rows.

<!-- config: csv webhooks userdata -->
```toml
[database]
kind = "sqlite"
name = "shop.db"
```

<!-- sample: csv -->
```python
from dataclasses import dataclass

from vector2 import App, Db, Model, Repo, Reply, Request, key, query, raw, unit
from vector2.csvfile import csv_reply, read_csv


class Order(Model):
    id: int = key()
    product: str

@dataclass
class Line:
    product: str

@unit
class Orders:
    db: Db
    orders: Repo[Order]

    @query(path="/export", public=True)
    async def export(self) -> Reply:
        return csv_reply(self.orders.find(), Line, name="orders.csv")

    @raw("POST", "/import", public=True)
    async def upload(self, request: Request) -> Reply:
        sheet = read_csv(request.body, Line)
        await self.db.add_all([Order.of(row) for row in sheet.rows])
        return Reply(204)

app = App(Orders)
```

<!-- calls: csv -->
```text
POST /orders/import text="product\npen\ncup\n"  -> 204
GET /orders/export                              -> 200 text "product\r\npen\r\ncup\r\n"
```

A webhook route checks the signature of the sender. Each event is handled once. It needs the table `webhook_receipts`: `vector db migrate` on PostgreSQL, or `db.create_tables(*MODELS)` with `MODELS` of `vector2.webhooks`.

<!-- config: webhooks -->
```toml
[github]        # the secret is in the vault: vector secrets set github.secret
```

<!-- sample: webhooks -->
```python
from dataclasses import dataclass

from vector2 import App, Db, Model, key, unit
from vector2.webhooks import GitHub, webhook


@dataclass
class Push:
    ref: str


class Seen(Model):
    id: int = key()
    ref: str


@unit
class Hooks:
    db: Db

    @webhook(path="/github", sender=GitHub)
    async def pushed(self, event: Push) -> None:
        await self.db.add(Seen(ref=event.ref))


app = App(Hooks)
```

<!-- calls: webhooks -->
```text
POST /hooks/github sign=github body={"ref": "main"}  -> 200
POST /hooks/github body={"ref": "main"}              -> 401 {"error": {"code": "E_WEBHOOK", "message": "the signature is not right"}}
```

Mark what belongs to a person. `UserData` exports it, and erases it completely or not at all.

<!-- sample: userdata -->
```python
from typing import Annotated

from vector2 import SIGNED_IN, Access, App, Caller, Db, Model, Role, command, key, provider, unit
from vector2.userdata import ErasedReport, Personal, PersonalKey, UserData, UserDataCan


class Profile(Model, tenant=True):
    id: int = key()
    tenant_id: str
    user_id: Annotated[str, PersonalKey(erase="blank")]
    name: Annotated[str, Personal()]                    # becomes ""

class Privacy(Role):
    can = UserDataCan.ERASE

@provider
def access() -> Access:
    return Access(roles=[Privacy])

@unit
class People:
    data: UserData
    db: Db

    @command(path="/", allow=SIGNED_IN)
    async def add(self, user_id: str, name: str) -> Profile:
        return await self.db.add(Profile(user_id=user_id, name=name))

    @command(path="/{user}/erase", allow=UserDataCan.ERASE)
    async def erase(self, user: str, dry_run: bool = False) -> ErasedReport:
        return await self.data.erase(user, dry_run=dry_run)

app = App(People, tokens={"ann": Caller("acme", "ann", ("privacy",))})
```

<!-- calls: userdata -->
```text
POST /people?user_id=u1&name=Ann token=ann     -> 200 {"id": 1, "tenant_id": "acme", "user_id": "u1", "name": "Ann"}
POST /people/u1/erase token=ann                -> 200 {"user_id": "u1", "dry_run": false, "tables": [{"table": "profiles", "deleted": 0, "blanked": 1, "kept": 0}]}
```

SMS goes through Twilio, push through Firebase. In tests, pass the fakes.

<!-- sample: notify -->
```python
from vector2 import App, command, unit
from vector2.notify import FakePush, FakeSms, Push, PushMessage, Sms


@unit
class Parcels:
    sms: Sms
    push: Push

    @command(path="/{id}/arrived", public=True)
    async def arrived(self, id: int, phone: str, device: str) -> None:
        await self.sms.send(phone, "Your parcel is here")
        await self.push.send(PushMessage(device, "Parcel", "It is here"))


sms, push = FakeSms(), FakePush()          # real app: [sms] and [push] in vector.toml
app = App(Parcels, provide=[sms, push])
```

<!-- calls: notify -->
```text
POST /parcels/1/arrived?phone=%2B15005550006&device=abc -> 200 null
```

FTP, SFTP, WebDAV and tus uploads are in [Storage](storage.md).

## 🤖 AI and agents

`@rag` answers a question from your documents and names its sources. `@cag` sends one small source whole. Both need a model provider and PostgreSQL.

<!-- config: rag -->
```toml
[database]
name = "shop"
user = "app"

[ai]
provider = "anthropic"          # keys: vector secrets set ai.api_key
                                # and, for the embeddings, ai.embedding_api_key
model = "your-model-name"
embedding_provider = "openai"
embedding_model = "your-embedding-model"
embedding_dimensions = 1536
sources = ["manuals"]
input_price = 1
output_price = 1
embedding_price = 1
```

<!-- sample: rag -->
```python
from vector2 import Answer, App, Caller, unit
from vector2.ai.knowledge import rag


@unit
class Help:
    @rag("manuals", instruct="Answer only from the manuals.", top_k=5, allow="help:ask")
    async def ask(self, question: str) -> Answer:
        """Answers a question about our products."""


app = App(Help, tokens={"demo": Caller("acme", "demo", ("help:ask",))})
```

The [gateway](ai-and-mcp.md#-model-calls-the-ai-gateway) counts and limits every model call. An [agent route](ai-and-mcp.md#-agent-routes-approvals-and-the-audit-log) runs a planner with the tools you list, and waits for a person before risky ones.

`agent_flow` turns the stream of an agent, such as a LangGraph graph, into a route stream.

<!-- sample: agent -->
```python
from vector2 import App, Flow, agent_flow, stream, unit


class Writer:
    async def astream(self, inputs, **options):   # a LangGraph graph has this
        for word in inputs["topic"].split():
            yield word


@unit
class Words:
    @stream(public=True)
    def write(self, topic: str) -> Flow[str]:
        return agent_flow(Writer(), {"topic": topic}, deadline="10s")


app = App(Words)
```

<!-- calls: agent -->
```text
GET /words/write?topic=one+two -> 200 lines ["one", "two"]
```

`[connect.NAME]` declares a remote MCP, A2A or UTCP server. Its tools are pinned by a digest.

<!-- config: connect -->
```toml
[connect.weather]
kind = "mcp"
url = "https://weather.example/mcp"
tools = ["forecast"]
pins = { forecast = "sha256:0000000000000000000000000000000000000000000000000000000000000000" }
```

<!-- sample: connect -->
```python
from dataclasses import dataclass

from vector2 import App, query, unit
from vector2.ai.connect import Connections


@dataclass
class Forecast:
    temp: int


@unit
class Trips:
    connect: Connections

    @query(public=True)
    async def weather(self, city: str) -> Forecast:
        answer = await self.connect.call("weather", "forecast", {"city": city}, into=Forecast)
        return answer.data


app = App(Trips)
```

Coding agents reach your app through MCP. You choose the operations, and Guard checks each call. Unit and method names are yours.

```sh
vector agent setup claude --dry-run          # show the changes, write nothing
vector mcp --app app.py --expose Tasks.add --role coding --level read
vector agent list                            # changes an agent proposed
```

## 🔌 Protocols

HTTP/3 is on. `http_tcp = true` adds HTTP/2 and HTTP/1.1. gRPC and GraphQL are switches, with extras to install.

<!-- config: protocols -->
```toml
[server]
http_tcp = true
grpc = true
graphql = true
```

`vector2.events.cloudevents` builds events in the CloudEvents format.

<!-- sample: cloudevents -->
```python
from vector2.events import cloudevents

event = cloudevents.build("order.created", "/shop", {"order": 7})
headers, body = cloudevents.to_structured(event)

assert headers["content-type"].startswith("application/cloudevents+json")
assert b'"order.created"' in body
again = cloudevents.from_structured(body, headers["content-type"])
assert again == event
```

**Experimental:** one policy says which operations are visible. JSON-RPC, A2A and others share it.

<!-- sample: jsonrpc -->
```python
import asyncio

from vector2 import Caller
from vector2.protocols import jsonrpc, policy


async def add(args, caller: Caller) -> int:     # args: the checked values
    return args["a"] + args["b"]


async def main() -> None:
    gate = policy.Policy([policy.Operation("math.add", add, "math:use",
                                           params={"a": int, "b": int})])
    rpc = jsonrpc.Rpc(jsonrpc.operations_methods(gate))
    call = (b'{"jsonrpc":"2.0","id":1,"method":"operations.call",'
            b'"params":{"name":"math.add","arguments":{"a":2,"b":3}}}')
    answer = await rpc.handle(call, Caller("acme", "ann", ("math:use",)))
    assert b'"result":5' in answer


asyncio.run(main())
```

**Experimental:** OGC API Features serves PostGIS tables. It is off until `enabled=True`.

<!-- sample: ogc -->
```python
from vector2 import App, Caller
from vector2.ogc import Exposure, ogc_unit

parks = Exposure("parks", table="parks", geometry="shape", title="Parks")

app = App(ogc_unit([parks], enabled=True),
          tokens={"ann": Caller("acme", "ann", ("ogc:read",))})
```

<!-- calls: ogc -->
```text
GET /ogc token=ann -> 200 {"title": "Vector2API OGC API Features", "description": "Tenant-scoped features from PostGIS tables", "links": [{"href": "/ogc", "rel": "self", "type": "application/json"}, {"href": "/ogc/conformance", "rel": "conformance", "type": "application/json"}, {"href": "/ogc/collections", "rel": "data", "type": "application/json"}]}
GET /ogc/collections token=ann -> 200 {"collections": [{"id": "parks", "title": "Parks", "itemType": "feature", "crs": ["http://www.opengis.net/def/crs/OGC/1.3/CRS84"]}], "links": [{"href": "/ogc/collections", "rel": "self", "type": "application/json"}]}
```

**Experimental:** a route that costs money answers `402 Payment Required` until the caller pays (x402).

<!-- config: payments ogc -->
```toml
[database]
name = "shop"
user = "app"
```

<!-- sample: payments -->
```python
from dataclasses import dataclass

from vector2 import App, Db, command, on_start, unit
from vector2.payments import PaymentGate, paid

payments = PaymentGate(facilitator="https://facilitator.example", network="base-sepolia",
                       asset="0x" + "0" * 39 + "1", pay_to="0x" + "0" * 39 + "2")

@dataclass
class Answer:
    text: str

@unit
class Answers:
    db: Db

    @on_start
    async def bind(self) -> None:
        payments.bind(self.db)          # used payments are kept in the database

    @command(path="/", public=True)
    @paid(payments, "0.01")
    async def create(self, question: str) -> Answer:
        return Answer(question)

app = App(Answers)
```

Its two tables are not part of `vector db migrate` yet. Make them once with `db.create_tables(PaymentReceipt, audit.AuditRow)`.

<!-- calls: payments -->
```text
POST /answers?question=hi -> 402 {"x402Version": 2, "error": "Send a payment.", "resource": {"url": "/answers"}, "accepts": [{"scheme": "exact", "network": "base-sepolia", "amount": "10000", "asset": "0x0000000000000000000000000000000000000001", "payTo": "0x0000000000000000000000000000000000000002", "maxTimeoutSeconds": 60}]}
```

**Experimental:** MQTT 5 has its own bridge class. See [MQTT](protocols.md).

## 🧪 Tests and tools

A test says by type what it needs. `Fake[Mail]` replaces `Mail` for one test.

<!-- sample: testing -->
```python
from typing import Protocol

from vector2 import App, provider, query, unit
from vector2.testing import Fake, TestApp, app_test, expect


class Mail(Protocol):
    async def send(self, to: str) -> str: ...

@provider
def smtp() -> Mail:
    raise RuntimeError("no real mail server in a test")

@unit
class Orders:
    mail: Mail

    @query(public=True)
    async def receipt(self, to: str) -> str:
        return await self.mail.send(to)

@app_test(App(Orders))
class TestOrders:
    api: TestApp              # the running app, over HTTP/3
    mail: Fake[Mail]

    async def sends_a_receipt(self):
        self.mail.answer(Mail.send, "sent")
        expect(await self.api.call("Orders.receipt", {"to": "ann"})).equals("sent")
```

The `vector` command makes, checks and runs projects. All commands are in [CLI](cli.md).

```sh
vector new shop --shape modular     # a new project
vector dev                          # serve and restart on changes
vector check                        # wiring and security checks
vector explain app.py               # what each route does
vector test                         # run the tests
vector add login                    # add an optional part
vector docs app.py                  # write docs/api.md
vector export openapi               # also postman, bruno, proto, graphql
vector db migrate                   # make and apply a migration
vector jobs run --workers 2         # run the job workers
```

The [VS Code extension](vscode.md) shows the app, its routes and live logs.

## 🏃 Running it

Settings are typed. A wrong or unknown key stops the start. Flavors are `dev`, `uat` and `release`.

<!-- config: running -->
```toml
[app]
name = "shop"

[server]
host = "127.0.0.1"
port = 8443

[shop]
currency = "EUR"

[flags]
new_prices = false

[limits]
max_inflight = 512
request_deadline = 10

[flavors.release.server]
workers = 2
```

<!-- sample: running -->
```python
from typing import Literal

from vector2 import App, flag, on_start, query, settings, unit
from vector2.web.health import HealthRoutes


@settings("shop")
class Shop:
    currency: Literal["EUR", "USD"]

@unit
class Prices:
    shop: Shop

    @on_start
    async def warm_up(self) -> None:
        ...                                  # runs before the first request

    @query(public=True)
    async def currency(self) -> str:
        return "USD" if await flag("new_prices") else self.shop.currency

app = App(Prices, HealthRoutes)
```

<!-- calls: running -->
```text
GET /prices/currency  -> 200 "EUR"
GET /live             -> 200 {"ok": true}
GET /ready            -> 200 {"ok": true}
```

`Secret` values are stored encrypted, never in code: `vector secrets set shop.api_key`. See [Config](config.md).

Web settings, each off or safe by default:

<!-- config: web -->
```toml
[cors]
origins = ["https://shop.example.com"]

[compression]
threshold = 1024

[security]
content_security_policy = "default-src 'none'"

[proxy]
trusted = ["10.0.0.0/8"]

[metrics]                # needs: vector secrets set metrics.token (32 characters or more)
enabled = true
public = true            # dev only; refused in release

[etag]
enabled = true
```

Static files come from `Static("public", path="/assets")` of `vector2.web.static`. See [Static files](routing-and-web.md#-static-files).

In production, `vector run` serves the app. `vector build --native` uses the server without Python when the app allows it (see [CLI](cli.md#which-server-vector-run-starts)). `vector new shop --docker` writes a Dockerfile. Linux comes first; see [Windows](getting-started.md#windows-unsigned-build).

```sh
vector run --flavor release
vector build --native
vector config check
```
