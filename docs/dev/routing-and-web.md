# 🌐 Routing and web

## 🧭 Units and routes

A **unit** is a class with `@unit`. Its methods are routes.

```python
from dataclasses import dataclass
from uuid import UUID

from vector2 import Caller, NotFound, command, query, unit


@dataclass
class Order:
    id: UUID
    product: str


@unit
class Orders:
    @query(path="/", allow="orders:read")
    async def recent(self, caller: Caller, limit: int = 20) -> list[Order]:
        ...

    @query(path="/{id}", allow="orders:read")
    async def one(self, caller: Caller, id: UUID) -> Order:
        ...

    @command(path="/", allow="orders:create")
    async def create(self, caller: Caller, product: str) -> Order:
        ...
```

| Decorator | Meaning |
| --- | --- |
| `@unit` | Marks the class. Path from the name: `Orders` is `/orders`. `@unit(path=..., max_inflight=...)` for options. |
| `@query` | A read, served with GET (QUERY when it takes a body, see below). Path from the method name: `recent` is `/orders/recent`. |
| `@command` | A write, served with POST. `method=` can change it. Also `isolation=` (transaction level) and `idempotent=`. |
| `@stream` | Items go to the client one by one. Server-sent events when the client accepts `text/event-stream`. |
| `@job` | Runs in the background queue, see [background](background.md). |

Options on `@query`, `@command` and `@stream`:

| Option | Meaning |
| --- | --- |
| `path` | Route path. `"/"` is the unit's own path. |
| `allow` | Permission the caller needs. |
| `public` | No caller needed. |
| `essential` | Still served when the server is overloaded. |
| `replica` | (query) May read from a database replica. |
| `mcp` | (query, stream and command) Exposed to MCP clients. Default `True`. |

Use `async def` when the method waits. A plain `def` must return quickly, because it holds up other requests.

### 🔎 Reads with a body: QUERY

A query string is read the way HTML forms are: `+` is a space in a name or value, and a real plus sign is `%2B`. A path is not a form, so `+` stays a plus there. A query string may be at most 1,024 bytes before decoding, and each text value in it is at most its own `MaxLen` in characters.

A search can be too large or too private for the URL. Give the `@query` one dataclass (or list) parameter. Then it is served with the QUERY method (RFC 10008) instead of GET. QUERY is safe and idempotent like GET, but the query is in the body.

```python
@dataclass
class Search:
    words: str
    limit: int = 20


@unit
class Orders:
    @query(allow="orders:read")
    async def search(self, caller: Caller, ask: Search, sort: str = "new") -> list[Order]:
        ...
```

```sh
curl --http3-only -X QUERY https://localhost:8443/orders/search?sort=new \
  -H 'content-type: application/json' --data '{"words": "red shoes"}'
```

- The body is JSON. Another content type gets 415, a missing one 400. A body that does not fit the type gets 400, as for a command. The handler's answers and these refusals carry `Accept-Query: "application/json"`.
- Path and query string parameters work as for GET. GET and HEAD on a QUERY-only path get 405, with `Allow: QUERY`.
- It stays a read: no write transaction, a GraphQL `Query` field, an MCP tool at the same level as a GET one, and `vector call` sends QUERY.
- `@cached` keys on the body as well, so two different bodies are two entries.
- OpenAPI lists it under `query`. The document is OpenAPI 3.2.0 when the app has a QUERY operation, 3.1.0 otherwise.
- A `@stream` cannot take a body.

### 🧱 Bodies and answers are classes, never a dict

A request body and an answer are classes with named fields. Every `@query`, `@command` and `@stream` says what it returns. The app does not start otherwise:

```text
Orders.one needs a return type, such as -> Order, or -> None. Return a dataclass or a Model, so the fields have names and types.
Orders.one returns dict. Return a dataclass or a Model, so the fields have names and types.
```

`dict`, `Mapping`, `TypedDict`, `Any` and `object` are refused in the answer, also inside a list, a tuple, a stream or a dataclass field. A `dict` body is refused too (`Orders.create(body): dict is not supported yet. ...`). Instead:

- Return a `@dataclass` or a `Model`, or a list of them. Use `-> None` when there is nothing to say.
- For rows of your own SQL, name the class: `await db.sql(t"...", Order)`. Without a class it is a `TypeError`, before the database sees the statement. Only a write without `RETURNING` needs none.
- For JSON whose keys are not known before, return `Reply.json(value)` and write `-> Reply`.

### 🎁 Dependencies

Annotated attributes are filled in by type:

```python
from vector2 import Db, unit


@unit
class Orders:
    db: Db
```

Mark a class or function with `@provider` and the framework finds it by type, with no listing. `@provider(scope="request")` makes a value that lives for one request. Handlers ask for it with `Inject[...]`. `App(..., provide=[...])` is for ready values. Names, interfaces, lists, replacements in tests and flavors are in [dependency injection](dependency-injection.md).

### 🧱 Middleware

```python
from vector2 import Call, Outcome, after, before


async def check_start(call: Call) -> None:
    ...


async def check_end(call: Call, outcome: Outcome) -> None:
    ...


@before(check_start)
@after(check_end)
@unit
class Orders:
    ...
```

`before(hook)` and `after(hook)` build middleware. Apply it as a decorator on a unit class or on one method (`python/vector2/core/middleware.py`).

### 🔢 Versions and caching

```python
from vector2 import cached, query, unit, versioned


@versioned(2)        # put above @unit: adds a version prefix to the path
@unit
class Orders:
    @cached(ttl="30s", tags=("orders",), share="tenant")
    @query(public=True)
    async def summary(self) -> int:
        ...
```

`@cached` goes above `@query`, as in `tests/test_cache_methods_api.py`. `share` is `"user"` (default), `"tenant"` or `"public"`.

`cached` caches a typed async method for `ttl`. `invalidate` clears entries by tag (`python/vector2/core/caching.py`). `versioned` is in `python/vector2/core/versions.py`.

### 🚦 Limits

```python
from vector2 import App, Limits

app = App(Orders, limits=Limits(max_inflight=512, request_deadline=10))
```

Requests over a limit get **503**. A `tenant_` limit gives **429**. A request that waits too long for Python is not started. Routes marked `essential` still work when others are refused.

### TCP connections

`max_connections` counts QUIC (HTTP/3) connections, and it is also an upper bound for TCP. The TCP listener (HTTP/1.1, HTTP/2, WebSocket and server-sent events) has two more limits, and the smaller number wins:

| Setting | Default | Why this value |
| --- | --- | --- |
| `tcp_connections` | 1,024 | Open TCP connections in all. Server-sent events keep a connection open for as long as the client listens, so a page with many listeners needs room. |
| `tcp_connections_per_address` | 256 | Open connections from one address. TCP and HTTP/3 each count their own, so one address may hold this many of each. An IPv6 /64 counts as one address. A reverse proxy sends all its users from its own address, so the limit must allow a proxy's pool. 256 still stops one client from taking the whole 1,024. A trusted proxy (`[proxy]`) is not limited here: its users are counted one by one, as below. |

### Live connections

Server-sent events, WebSocket and WebTransport also take seats. `max_live` (64) is how many each kind may have at once, in one worker. One tenant gets a quarter of them (16), and one caller a sixteenth (4). Without credentials, a client address is both: 4 seats. An IPv6 /64 counts as one address, and behind a trusted proxy it is the address that the proxy forwarded. Raise it for a page with many listeners:

```python
app = App(Shop, limits=Limits(max_live=800))      # 200 for a tenant, 50 for a caller
```

Over HTTP they are open requests too, so `max_inflight` must be higher. A stream of JSON lines takes no seat.

With `[server] workers` above 1, every worker listens for HTTP/3, HTTP/2 and HTTP/1.1 on the same port, and the system spreads new connections over them. Each worker counts its own limits. WebSocket (`websocket_origins`) and WebTransport still need one worker.

A refused connection is closed at once and counted in `vector_connections_refused_total`. It is also written to stderr, one line per minute with the count since the last line. Each connection is a file descriptor, so `ulimit -n` (often 1,024 on Linux by default) must be above `tcp_connections` plus the files the app needs. Otherwise the accept loop waits and the operating system refuses connections.

```python
app = App(Shop, limits=Limits(tcp_connections=4_096, tcp_connections_per_address=512))
```

In `vector.toml`: `[limits]` with the same names. `vector2-server` reads them from `.vector/native/app.manifest`.

### 🚀 Start and stop

```python
from vector2 import on_start, on_stop
```

`on_start` and `on_stop` register code that runs when the app starts and stops (`python/vector2/core/lifecycle.py`).

### 🏁 Running

```python
app = App(Orders, provide=[...], tokens={"demo": Caller("demo", "one", ("orders:read",))})

if __name__ == "__main__":
    app.run(cert="cert.pem", key="key.pem")
```

`vector dev` and `vector run` start the app from `vector.toml` instead. See [CLI](cli.md).

## 🔀 CORS

Off until you list origins. Exact origins only (`python/vector2/web/cors.py`).

```toml
[cors]
origins = ["https://shop.example.com"]
methods = ["GET", "POST"]
headers = ["content-type", "authorization"]
credentials = false
max_age = 600
```

Defaults: `methods` GET, HEAD, QUERY, POST, PUT, PATCH, DELETE; `headers` content-type and authorization; `max_age` 600 seconds.

## 🍪 Sessions

Signed cookie sessions. The key comes from the vault:

```toml
[session]
max_age = 86400
same_site = "Lax"        # or "Strict"
```

```sh
vector secrets set session.key   # at least 32 characters
```

`previous_key` still opens cookies made with the old key, so you can rotate it. Code: `vector2.web.sessions.Sessions`.

A browser sends a cookie by itself, so a request that has the session cookie and may write (every method but `GET` and `HEAD`) needs one `Origin` header of your own website, or one of `[cors] origins`. Otherwise the answer is **403** and the handler does not run. `*` in `[cors]` names no website. A browser sends both headers by itself. A script or another client that sends the cookie sets `Origin` to a listed origin. Over HTTP/2 and HTTP/3 there is no `Host` header, so your own website is known by `Sec-Fetch-Site: same-origin`, which current browsers send. For older browsers, list your own origin in `[cors] origins`. A `GET` must not change anything.

## 📦 Compression

On by default. Bodies smaller than `threshold` (1024 bytes) are sent as they are.

```toml
[compression]
enabled = true
threshold = 1024
codings = ["zstd", "br", "gzip"]   # the default order; a coding is used only if its module is installed
```

The server picks the first coding in `codings` that the client accepts (`python/vector2/web/compression.py`).

## ⬆️ Uploads

Files from multipart forms. Written to a folder relative to `vector.toml`.

```toml
[uploads]
folder = "uploads"
max_file_bytes = 26214400      # 25 MiB
max_total_bytes = 104857600    # 100 MiB
max_parts = 20
max_field_bytes = 65536
```

Names are made safe (`safe_name`). A request over a limit is refused with `TooLarge`.

## 📤 Outgoing HTTP client

```toml
[http_client]
timeout = 10.0
retries = 2
max_response_bytes = 10485760
max_redirects = 5
allow_private = false          # refused in release
```

Build it from settings with `vector2.web.client.Client.from_settings(...)`. Calls to private or loopback addresses are refused unless `allow_private` is set.

## 📊 Metrics

```toml
[metrics]
enabled = true
path = "/metrics"
allow = ["127.0.0.1/32", "::1/128"]
public = false                 # refused in release
```

`/metrics` is off by default. It is served only to the networks in `allow`, with the token of `[metrics]`. Behind a proxy, name the proxy in `[proxy]`. The text is Prometheus format (`vector2.web.metrics.render`).

## 🛡️ Security headers

Every answer has `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY` and `Referrer-Policy: no-referrer`, over HTTP/1.1, HTTP/2 and HTTP/3, errors too. Outside dev it also has `Strict-Transport-Security` for one year. A header that a handler sets is left as it is.

```toml
[security]
hsts_seconds = 31536000
hsts_subdomains = true
content_security_policy = "default-src 'none'"
# frame_options = "SAMEORIGIN"
# headers = false            # send none of them
```

## 🧭 The client's address

```python
from vector2 import ClientAddress, query, unit


@unit
class Visits:
    @query(public=True)
    def where(self, client: ClientAddress) -> str:
        return client.ip
```

Behind a proxy, name its networks. Only then is its header read, from the right, up to the first address that is not a trusted proxy. The rate of public routes and `[metrics].allow` use the same address.

```toml
[proxy]
trusted = ["10.0.0.0/8"]
header = "x-forwarded-for"   # or "forwarded": the one that your proxy writes
```

## ✅ Field rules

`Email`, `Url` and `Pattern` are checked by the engine for bodies, path and query values, and models, before any Python runs. The OpenAPI document shows them.

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import Email, Pattern, Schemes, Url


@dataclass
class Signup:
    email: Email                                    # at most 254 characters
    site: Url | None = None                         # http or https
    hook: Annotated[str, Schemes("https")] = "https://example.com/in"
    code: Annotated[str, Pattern(r"[A-Z]{3}-[0-9]+")] = "ABC-1"
```

A pattern must match the whole text. It is Rust's `regex`: no look-around, no back-references, and its time grows only with the length of the text. `\d` also matches digits of other scripts, so write `[0-9]` for ASCII. A URL does not protect from calls to private addresses; the outgoing HTTP client does that.

## 🏷️ ETag

`@query(path="/mine", allow="notes:read", etag=True)` tags the answer with a hash of its bytes. A request with that tag in `If-None-Match` gets 304, after sign-in and permissions were checked. The answer says `Cache-Control: private, no-cache` and `Vary: authorization, cookie`, so no shared cache gives it to another user. The handler still runs: this saves traffic, not work. `[etag] enabled = true` does it for every GET query, also those without Python.

## ❤️ Health

```python
from vector2 import App, Db, provider
from vector2.web.health import HealthCheck, HealthRoutes


@provider
class Database(HealthCheck):
    name = "database"
    db: Db

    async def check(self) -> bool:
        await self.db.count(Setting)      # a Model without tenant=True
        return True


app = App(HealthRoutes, Orders)
```

A check has no caller, so it cannot read a table with `tenant=True`: count a table without tenants. `/ready` has the rate of `Access(rate=...)`, if there is one.

`/live` asks nothing. `/ready` asks every check at once, each for at most `[health] timeout` seconds (2), and answers 503 when one fails. Both answer only `{"ok": true}` or `{"ok": false}`. The log names the check.

## 📁 Static files

```python
from vector2 import App
from vector2.web.static import Static

app = App(Static("public", path="/assets"), Orders)
```

Files of `public/`, next to this file, without a token. No `..`, no names that start with a dot, no links that lead out of the folder, no folder listing. Ranges and ETag work. A name with a hash, such as `app.3f9a2b1c.js`, is cached for a year; others are checked each time.

## Not built

- `If-Match` with 412. A `version()` field already answers 409 to an old version.
- `ETag` for `QUERY`, streams and raw routes.
- `Deprecation` and `Sunset` on streams, on routes without Python and on answers the engine makes itself, such as 401.
- Limits of `Email`, `Url` and `Pattern` for values that your own code writes to the database.
- The headers on the answer to a request whose head cannot be read.

## Error responses

```toml
[server]
errors = "problem"
```

The HTTP transports send framework errors as `application/problem+json`.
The body contains `type`, `title`, `status` and `detail`, with
`code` and validation `fields` as extensions. `type` is `about:blank`.
Status codes, authentication challenges, and retry headers retain their
HTTP meaning. OpenAPI advertises the selected media type and schema.
The default `errors = "vector"` uses the Vector JSON envelope. gRPC and
GraphQL use their own protocol error forms. [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457.html).

## 📖 API document: /openapi.json

```toml
[server]
openapi = true                 # unset: on in dev, off in uat and release
```

`GET /openapi.json` answers the OpenAPI document of the app, the same bytes as `vector export openapi`. It is public, so turn it on outside dev only for an API that may be seen by anyone (`vector config check` warns in release).

- The document is made once, when the server starts. The engine answers it from memory, without Python, so `vector2-server` serves it too (`vector build --native` writes it into the manifest).
- The answer has `x-content-type-options: nosniff` and `content-security-policy: default-src 'none'; frame-ancestors 'none'`. There is no HTML viewer: open the URL in a tool that reads OpenAPI.
- An app route at `GET /openapi.json` stops the start while the document is on. Move the route, or set `openapi = false`.
- When the setting is unset and the document cannot be made, the app starts without it and logs why. With `openapi = true` that is an error.

## 🐳 Docker

`vector new my_shop --docker` writes a `Dockerfile` and `.dockerignore` (`python/vector2/web/docker.py`).
Before `docker build`, put the `vector2api` wheel and a Linux `uvloop` wheel (for example from `pip download uvloop==0.24.0 --only-binary=:all: --platform manylinux2014_x86_64 --python-version 3.15 -d wheels`) in `./wheels`. The image installs from there with no network.

## 🔧 WebSocket and gRPC

```toml
[server]
websocket_origins = ["https://shop.example.com"]   # exact origins
http_tcp = true                                    # needed for grpc and graphql
grpc = true
graphql = true
```

A gRPC call is admitted before its message is read: its route, its credentials, the permission of the route and the limits are checked first. A refused call gets its answer without its message being read or decoded. The values of the message are checked after that, once it is read.

## Route admission

```python
from vector2 import AdaptiveLimit, Caller, Rate, query, unit

@unit
class Orders:
    @query(
        allow="orders:read",
        rate=Rate(100, per="minute"),
        adaptive=AdaptiveLimit(minimum=4, maximum=32, target_ms=80),
    )
    async def recent(self, caller: Caller) -> list[Order]:
        return await self.orders.recent(caller.tenant)
```

`Rate` supports `second`, `minute` and `hour`. Each caller's window starts with its first admission on the declared route. URL parameters and query strings share the route's allowance. The response is `429 E_RATE_LIMIT` after the allowance is used. `Retry-After` gives the remaining window in seconds, rounded up. Verified callers are keyed by tenant and subject. Fixed credentials with an empty `user_id` have individual allowances. Public routes use [the client's address](#-the-clients-address): behind a proxy that `[proxy].trusted` names, the one in its header, else the address of the connection. Without that setting, clients behind the same proxy share its allowance. An IPv6 /64 network counts as one address.

All HTTP listeners in one app use the same counters. Linux workers share their supervisor's bounded counters, including across worker replacements. Separate server instances each have their own allowances. The table has 16 shards with 1,024 slots each: half for verified callers and half for addresses, so a flood of addresses on a public route cannot take the places of signed-in callers. It reuses expired slots and answers `503 E_OVERLOAD` when it finds no free slot or the lock stays busy. Expect that from about 6,000 callers, or 6,000 addresses, within one window, and earlier with several limited routes, because each route counts on its own. Prefer a short window on a public route. Use `rate` on queries, commands, native queries, raw routes and streams. Calls through MCP go through HTTP and count too. A tool that an agent route calls inside the app does not count, and neither does it use the route's `AdaptiveLimit`: put the `Rate` in front of the agent, or lower its `tool_calls`.

`AdaptiveLimit` is available on queries, commands and native queries. It bounds active requests on one route per worker and starts at `minimum`. The permit stays held until the response finishes or the client disconnects. The controller runs after at least eight samples and 100 ms. It lowers the cap by a quarter, at least one place, when at least a quarter of samples reach `target_ms`. If every sample is fast and the route refused work at its cap, it adds one place. Timing covers validation and handler work after reads of the request body, and ends before writing the response. Slow failures and cancellations can reduce the cap. Requests above the cap get `503 E_OVERLOAD` with `Retry-After: 1`.

Choose `target_ms` from the route's healthy handler latency and allow room below the request deadline. Choose `maximum` to fit the route's share of the worker and its dependencies. Global, unit and tenant limits continue to apply. Set a route policy only where its callers need a separate budget or its latency changes under load.
