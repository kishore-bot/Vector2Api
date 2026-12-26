# Changelog

All notable changes to Vector2API. Versions follow the tags (`vX.Y.Z`).

## 1.0.0 (26 December 2026)

How to upgrade: [the steps](docs/dev/upgrade-to-1-0.md).

### Change your code
- Breaking: `--approve-action` of `vector mcp` and `vector guard task` is gone. A person approves a reviewed action at a terminal with `vector guard grant`. It holds for 10 minutes and one call. An `ASK` answer has `action`, the name of the action, in place of `approval`. Run `vector agent setup` again if your MCP settings have the old flag.
- App operations that write, called through `vector mcp`, pass the same Guard steps as other tools that change something: the policy, `review_tools` (new name: `call_operation`), the live checks and the audit. A write is refused, with the reason, while the checks of the project fail.
- `[session]`: a request that writes and has the session cookie needs an `Origin` of your own website or of `[cors] origins`, else 403. Browsers send it. A script that sends the cookie sets it. See [the session section](docs/dev/routing-and-web.md).
- Payments: the table `payment_receipts` has two more columns. Paid calls fail, and nothing is charged, until your table has them: see [the steps](docs/dev/payments.md#-upgrade-a-payment_receipts-table). An AP2 mandate pays once, so give each one a `jti`. The facilitator URL is `https`; plain `http` is for this computer only.
- File bridges and FTP refuse a server with a private address. For a server of your own network pass `allow_private=True`.
- One address may call a `@webhook` route 100 times a second. Set another `rate=` if you need more, and `[proxy]` when you are behind one.
- `.vector/` must be a real folder of yours, not a link.
- HTTP/3 takes at most 256 connections from one address, as TCP does (`Limits.tcp_connections_per_address`). A proxy that `[proxy]` names is not limited.
- Text with a zero byte for PostgreSQL answers 400, not 500. A gRPC call without permission is refused before its message is read, so its answer no longer depends on the message.
- `vector2-server` refuses a limit of 0 in its manifest, as Python does.

### Faster
- The Linux x86_64 wheel is trained on an app with a database, login and checked bodies. A request needs 2 to 15% less CPU than with the training of 0.4.0. See [the numbers](docs/dev/performance.md).

### New
- `Limits(max_live=...)`: how many server-sent event, WebSocket and WebTransport clients one worker serves. It was always 64. Clients without credentials have 4 seats per address; they shared 4 in all.
- `keep_days` of a webhook sender: receipts of handled events are removed after 30 days.

### Fixed
- A route that uses `Storage` works without a database. It answered 403.
- `vector db migrate` makes the tables of the audit log (`audit_rows`) and of payments (`payment_receipts`) for an app that imports them.
- A `@stream` that returns a flow that has ended answers 503. It answered 500.
- `vector add sqlite` works.
- `vector dashboard` and `vector pulse` sometimes said that the Pulse file is not valid, when the server wrote it at the same moment.

### Documents
- New: [All features](docs/dev/features.md), one page with a tested sample of each part, and [What stays the same](docs/dev/stability.md).

## 0.4.0 (alpha, pre-release)

### Change your code
- Breaking: `db.sql(...)` needs the class of its rows: `await db.sql(t"SELECT ...", Total)`. Rows are never dicts. The class is a `Model`, or a dataclass whose fields have the names of the columns. Without it the call is a `TypeError`, before the database sees the statement. A write without `RETURNING` needs no class. `db.admin_sql` is as before.
- SQLite and MySQL: `db.sql(..., SomeClass)` gives dates, times, UUIDs, decimals and bools as such, and refuses a column that does not fit the class, as PostgreSQL does. Before, a time came back as text.

### Data: sums, pages, saves, search, secrets
- New: `db.group(ResultClass, select)`, `db.sum`, `db.avg`, `db.min`, `db.max`.
- New: `db.page(select, size=, after=)` gives `items`, `next` and `total`. `Query.paged`, and generic dataclasses such as `Page[Order]` as answers.
- New: `db.save_by(row, *unique_columns)` adds or changes. `Repo.save_by`. Change your code: a `@repo` class with its own method `save_by` must rename it.
- New: `Annotated[str, Searchable()]` and `Model.field.search(words, ranked=)`.
- New: `Annotated[str, Encrypted()]`, with `database.encryption_key` in the vault and `old_encryption_keys` for a key change.
- SQLite: `now()` times are stored with microseconds, as other times, so that they sort together. Repair the rows of older versions once: see [the upgrade page](docs/dev/upgrade-to-0-4.md).
- See [docs/dev/data.md](docs/dev/data.md).

### A row with its children in one query
- New: `await db.load(TaskFull, id)`. The class says what to load, with `Children`, `Through` and `Count` in `Annotated`. Every database gets one statement.
- New: `query(Task).get(TaskFull)` is the same as a route that Rust answers without Python. Rust reads the children from PostgreSQL's binary form, so no JSON is made in the database.
- See "A row with its children" in [docs/dev/data.md](docs/dev/data.md).

### Fewer trips to the database
- `db.add` of a row with references to tenant models (`Ref`) sends one statement. It sent four with one reference and five with two. The check and its locks are the same.
- Change your code: a failed `db.add` of such a row, for example a duplicate, now ends the transaction, as it always did for rows without such references. Put it in `async with db.transaction():` to go on after a `Conflict`. A missing reference (`NotFound`) still does not end it.
- A `@command` whose first statement is a read starts its transaction in the same trip.
- New: `total, open_, late = await db.counts(select, condition, ...)` gives several counts in one query.
- New: `total, open_ = await db.counts_of(Task.project_id, id, condition, ...)` also raises `NotFound` when the project does not exist. On PostgreSQL that is one statement.
- New: `await db.add_all(rows)`. PostgreSQL stores rows of one model together, up to 128 in one statement. `Repo.add_all` uses it.
- The SQL text of a query is written once for each shape and used again with other values.
- New: a page filter can be any condition: `.filter(due_before=Task.due < Given, q=Task.title.icontains(Given), label=Through(...))`. `Given` is the value of the client. A page has up to 8 filters (it was 6).
- See [docs/dev/data.md](docs/dev/data.md) and [P90](docs/project/records/P90.md).

### Coding agents know your code
- New MCP tools: `find_code` (what exists for a task and where new code belongs), `who_uses` (callers, routes, jobs and tests), `decisions` (why the code is so) and `check_code` (accepted, or each broken rule with file, line and fix). Run `vector agent setup` again to give your agent the new steps.
- New: `vector decision add`, `list` and `confirm` keep reasons and lessons in `docs/decisions/` and say when their code changed.
- New: `vector agent task start NAME --allow PATH` limits the files an agent may change.
- `run_tests`, `vector guard task` and proposed tests run in a sandbox on Linux: no network, none of your files. A test that needs the internet or a file outside the project fails there. Without user namespaces the tests run as before, and the message says so.
- See [docs/dev/ai-and-mcp.md](docs/dev/ai-and-mcp.md).

### Web
- Change your code: every answer now has `X-Content-Type-Options`, `X-Frame-Options: DENY` and `Referrer-Policy: no-referrer`, and outside dev `Strict-Transport-Security`. A page that you frame needs `[security] frame_options = "SAMEORIGIN"`.
- Change your code: `[metrics].allow` is now enforced, by default only this machine. A scraper elsewhere needs its network there.
- New: `Email`, `Url`, `Schemes` and `Pattern` for fields, checked by the engine.
- New: `[proxy] trusted` and `client: ClientAddress`. The rate of public routes uses the client's address behind a proxy.
- New: `@query(etag=True)` and `[etag] enabled`, with 304.
- New: `HealthRoutes` with `/live` and `/ready`, and `Static(folder, path=...)`.
- See [docs/dev/routing-and-web.md](docs/dev/routing-and-web.md).

### Ready-made login
- New: `vector2.login`. `Login(...)` with `App(SignIn)` gives sign-up, log-in, refresh and logout with tokens in the body or in cookies, API keys, and accounts per tenant on all five databases. `TwoStepSignIn` adds TOTP with recovery codes, `PasskeySignIn` passkeys and `PasswordReset` "forgot password". An app that does not use it loads none of it.
- New: a handler can take `request: Request` as its first parameter, for its headers.
- Fixed: on MongoDB `db.update` and `db.change` could return `None` when the row was deleted at the same time. They write and read in one step now.
- Fixed: `vector check` said SEC003 (no access rule) for routes with `allow=SIGNED_IN` and for the routes of the ready login.
- Add it with `vector add login`. See [docs/dev/login.md](docs/dev/login.md).

### Only what you use
- An app loads only the parts that it uses. A small app without a database loads 48 modules of the framework, not 91.
- New: `vector check` and `vector build --native` warn about files that import each other, `shared/` that uses a feature, features that reach into each other, packages that are unused or not declared, and add-ons that nothing uses. `vector check --json` gives them the level `warning`. The check still passes.

### CSV, incoming webhooks, personal data, SMS and push
- New: `csv_reply(self.orders.find(), OrderLine)` streams a CSV download, and `read_csv(request.body, NewOrder)` gives typed rows or the bad lines. Cells that a spreadsheet would run as a formula are made harmless.
- New: `@webhook(path="/stripe", sender=Stripe)` checks the signature of a call and handles each event once, in one transaction with your writes. `Stripe`, `GitHub` and your own `Hmac` senders. It needs the table `webhook_receipts`: run `vector db migrate`.
- New: `PersonalKey` and `Personal` mark what belongs to a person. `UserData` exports it as JSON, and erases it completely or not at all.
- New: `sms: Sms` (Twilio) and `push: Push` (Firebase), sent at once or through the job queue.
- A `@raw` method that is an `async def` can use the database now, in the caller's tenant.
- Add them with `vector add csv webhooks userdata notify`. See [docs/dev/integrations.md](docs/dev/integrations.md).

### Roles and rules
- New: roles (RBAC) and rules (ABAC) as classes. `class Admin(Staff): can = OrderCan.REFUND`, `@rule(OrderCan.REFUND)` with a method `allow` (may this happen?) or `only` (which rows are visible?), and one `Access(...)` that also holds the CORS rules and a rate for all routes. Mistakes stop the app before it serves.
- New: `StoredRoles()` keeps roles in the database. Admins add them and give them to users while the app runs. Nobody can give more than they have.
- New: `order: Order` with `{id}` in the path loads the row for a method, in the caller's tenant.
- New: `user.can(OrderCan.REFUND)`.
- See [docs/dev/access.md](docs/dev/access.md).

### Limits, tests and errors
- New: `Rate(100, per="minute")` limits each caller of a route, and `AdaptiveLimit(...)` changes the number of requests a route works on by its answer time. Workers of one server on Linux share the caller limits. See [docs/dev/routing-and-web.md](docs/dev/routing-and-web.md).
- New: `vector dev --sql` prints the statements behind each request, and `TestApp.queries(at_most=...)` fails a test that sends too many.
- New: `vector test --fuzz` (it also knows the roles of its callers) sends generated requests from the OpenAPI document to a throwaway app.
- New: `[server] errors = "problem"` gives errors in the RFC 9457 form.
- New: `Only(...)` rules say which tool arguments may pass without a human. The description of a remote tool is checked before each call, so each call sends one more request. A shortened UTCP pin of a long description must be reviewed and pinned again.

### Other

- Faster on one CPU with many clients: the network thread wakes Python once for all requests that are ready together. Small routes did 1.6 to 3.9 times as many requests a second. One client and most routes with a database see no real change. See [P91](docs/project/records/P91.md).
- Rows are indexed for `scope()` only when a request uses it. A list of 20 rows is about 6 % faster.
- Web commands with sessions, CORS or compression make their arguments once, JSON is compressed without a Python text in between, and an HTTP/3 upload in many parts is copied once less.
- HTTP/2 uses 128 KiB of receive credit per stream, within the existing
  256 KiB connection window. Large uploads completed within the existing
  deadline in the delayed, lossy P88 test. The local benchmark drivers
  and their results are in [P88](docs/project/records/P88.md).
- Fixed: an empty part inside an HTTP/3 upload without `content-length` ended the body, so the rest was lost without an error. Now only the client's end of the stream ends it. More than 1,000 empty parts, or an empty part followed by data and trailers, get 400.
- Fixed: `icontains` and `istarts_with` on MongoDB were always refused ("the operator $options is not allowed").
- Fixed: the first answer on every new HTTPS connection (HTTP/1.1 and HTTP/2) waited about 40 ms, because the server did not set `TCP_NODELAY`. HTTP/3 was not affected.
- Fixed: a new connection needed one round trip too many and slow P-384 keys. The TLS handshake now takes 0.6 to 0.7 ms instead of about 2.8 ms on one computer (HTTP/1.1, HTTP/2 and HTTP/3).
- New: TLS uses the post-quantum key exchange `X25519MLKEM768` with clients that support it. The TLS library is now `aws-lc-rs`; the engine file is about 2.8 MB larger.
- New: `[server] workers` above 1 also works with `http_tcp = true`. Before, the app refused to start, so HTTP/1.1 and HTTP/2 were limited to one CPU core for Python code. WebSocket and WebTransport still need one worker.
- `vector call` without `--url` uses the port of `[server]` in `vector.toml`. It always used 8443.
- `vector doctor` on Windows says what to do when Application Control blocks the unsigned engine file.

## 0.3.0 (alpha)

### Change your code
- Breaking: `MaxLen` and `MinLen` count characters, not UTF-8 bytes. A text of 3 accented letters now fits `MaxLen(3)`. A text of 1 accented letter now fails `MinLen(2)`. Error messages say "characters".
- Breaking: a `str` with no `MaxLen` holds at most 4,096 characters, not 1,024 bytes. Every text is also at most 1 MiB of UTF-8. A `MaxLen` above 262,144 characters stops the app at startup.
- Breaking: a query string may be at most 1,024 bytes (as before), and the error now says so. In a query, `+` means a space, as in HTML forms. Send a real plus sign as `%2B`. `vector call` already does.
- Breaking: the OpenAPI extensions `x-vector-min-bytes` and `x-vector-max-bytes` are gone. Text uses `minLength` and `maxLength` (characters), and `x-vector-max-bytes` now gives the byte ceiling.
- Breaking: the ORM checks text lengths with `char_length`, not `octet_length`. A table made before this version keeps its old check until it is migrated.
- New: a body field may be a union of plain types, such as `int | str | None`. Each JSON value is read by the one member of its kind. A union that JSON cannot tell apart stops the app at startup, with a sentence that says what to write: `int | float` (write `float`), `date | str` (write `str`), `list[int] | list[str]`. A union is not allowed in a path or query value.
- An `Idempotency-Key` digest now uses the parsed JSON: spaces and member order do not change it. `1` and `1.0` differ. Keys stored before this version still match their request.
- A route must say which class it returns. `dict`, `Any` and a missing return type now stop the app at startup. Return a dataclass, a `Model` or a `Reply`.
- The AI ledger has a new schema. Apply `vector ai upgrade` before the new version starts. Workers of 0.2.0 keep working after it.

### Automatic dependency injection
- `@provider` classes and functions (also with `yield`) are found by type. `provide=[...]` is optional.
- New: constructor parameters, `Named`, interfaces with `gives=`, `list[T]`, `replace=[...]` in tests, and `@provider(flavor="dev")`. See [Dependency injection](docs/dev/dependency-injection.md).

### Flow
- New: `StateFlow` (a value and its changes) and `SharedFlow` (one source, many listeners, bounded, with `overflow` and `max_listeners`). `flow.share(scope, ...)` and `flow.state(scope, ...)` feed them inside a scope. In one process only. See [Coroutines and Flow](docs/dev/coroutines-and-flow.md).
- New operators on `Flow`: `combine`, `zip`, `merge`, `debounce`, `distinct`, `flat_map_latest`, `on_each`, `catch` and `retry`.
- A `@stream` route can return a `SharedFlow` or `StateFlow`. Rust encodes each item once and sends the same bytes to every listener (NDJSON and SSE), with a bounded queue per listener. A client that leaves is removed at once. At app shutdown every listener ends after the items it holds; the flow stays usable. One `max_listeners` limit covers Python and `@stream` listeners; a listener over it gets 503 `E_OVERLOAD`. An item too big for SSE makes `emit` raise while an SSE listener is attached.
- `map`, `filter`, `on_each` and `distinct` share one loop, so a chain of them costs much less for each item.

### AI
- New: `@rag` and `@cag` routes that return an `Answer` with its sources.
- New: `@agent_route` runs an agent as a route. It pauses for a person's approval, and an audit log keeps each tool call.
- New: `[connect.NAME]` calls declared MCP, A2A and UTCP tools.
- The gateway can stream, propose tool calls and use a self-hosted server.
- New: `vector ai usage` and the `AiUsage` unit report tokens and cost by day, user and feature. Warnings come at 80% of the budget and on a sudden rise.
- New: `[ai] redact` hides emails and phone numbers from the model. It needs the secret `ai.redact_key`.
- New: `History` keeps a long chat inside a token budget.

### One ORM for five databases
- New: Neo4j (`kind = "neo4j"`). A `Ref` is also a real relationship, and `db.reach` finds rows up to 5 steps away.
- MongoDB has transactions (a replica set is needed), Ref checks and `on_delete`.
- `Repo.linked(rows, Model.ref_field)` loads the rows that a Ref points at, without one query per row.
- Decimals sort and compare exactly on SQLite, MongoDB and Neo4j. SQLite now refuses more than 34 significant digits.

### Search and writes (P84)
- New: `Model.field.icontains(text)` and `istarts_with(text)` search without case on every database. `%`, `_` and `\` are plain text. SQLite folds ASCII letters only; each database's letter rules are in [Search without case](docs/dev/data.md#search-without-case).

- New: `Limits.tcp_connections` (default 1,024) and `Limits.tcp_connections_per_address` (default 256) set the TCP limits, in `vector.toml` `[limits]` and in `vector2-server`. They were fixed in code: 256 in all and 128 per address. `max_connections` still caps TCP too. Refused connections are in the metrics and logged once a minute.

- New: `db.set_many(Model, Model.field, {key: value}, keep_version=...)` sets one field of many rows, all or none, tenant-safe, at most 1,000 keys. A model with `version()` needs `keep_version=True` (an explicit choice: readers of the old version get no `Conflict`). See [Many rows in one update](docs/dev/data.md#many-rows-in-one-update).
- Errors name the fix: `{Caller.tenant}` in `db.sql` and a raw `UPDATE ... SET` now say what to write instead.

### Test classes with injection
- `@app_test(App(...))` runs a class of tests over HTTP/3. `api: TestApp` and `mail: Fake[Mail]` are filled by type, with a new app for each test.
- `@unit_test(Unit)` runs one unit with no server. `Fake[T]` records calls, and an answer must have the method's return type.
- `@cases(...)` gives named cases. A mistake in a test class stops the test module at import, with the text that says what to write.
- In `@unit_test`, a provider that the unit needs and the test does not declare is a strict fake. `Real[T]` takes the real one. An undeclared `Db` is an error.
- A hand-written fake class can be a field (`mail: HandMail`). Shared fields come from a base class that test classes inherit. `@cases` works with pytest fixtures.
- Return types are checked. Static methods, class methods, generators and nested classes stop the import. A property or attribute of a fake fails when the app reads it, unless the test sets it.
- A unit test fakes a `Db` (`db: Fake[Db]`) without database settings. A unit that another unit needs is a strict fake of its contract, or `Real[Unit]` for the real one.
- `vector test --database` runs the app on a fresh PostgreSQL cluster for the run; rows from one test stay for the next test of the run.

### Windows
- `vector dev` (with reload), `run` with one worker, `test`, `call`, `check`, `explain`, `config` and `doctor` work on Windows. Before, `vector dev` and `vector test` crashed or refused.
- A feature that needs Linux (`profile`, `mcp`, `guard`, `pulse`, several workers, `test --database`) says so in one line. `vector doctor` lists them.
- Ctrl+C and Ctrl+Break let running requests finish. The Windows wheel is not signed yet.

### Fixed
- `client_key()` gave None in a command that runs in a transaction. It now gives the `Idempotency-Key` there too.
- A stop cut off running HTTP/1.1 and HTTP/2 requests when no HTTP/3 request was open. The server, `vector2-server` too, now waits for them as for HTTP/3: at most `[limits] drain` seconds. Requests cut off after that are counted, a silent connection does not hold the stop, and a second signal still stops at once.
- Agent memory (`vector2.ai.memory`) failed on a real PostgreSQL.
- Soft delete (`Deleted`) removed the row for real on SQLite, MySQL and MongoDB. It now marks the row, as on PostgreSQL.
- MongoDB skipped field rules (`Range`, `MinLen`, `MaxLen`, choices).
- MySQL could round a decimal without a message. It now refuses it.
- Install hints named the package `vector2`. They now say `vector2api`.
- A `@provider` class that was imported from another module was counted twice, and the app did not start ("there is more than one").
- PostgreSQL: a client that left while its request opened a database connection made the pool throw that connection away. Many such clients could keep the pool empty for all others. The connection is now finished and kept.
- PostgreSQL: a query that was given up cost its connection. Now the connection stays if the query ends within 20 ms. A longer one is stopped as before.
- HTTP/2: a client that started more than 64 requests before it knew the limit (32 at a time) lost its connection. Now the requests above the limit are refused one by one, up to 128 in the life of a connection.
- `v2_transport::call`, the HTTP/3 client for tools, could give a short answer without an error after 16 empty parts.

### Performance and build
- The Linux x86_64 wheel of `vector2-server` is built with PGO ([P73](docs/project/records/P73.md)).

## 0.2.0 (alpha)

Changes since 0.1.0. The 0.1.0 release and its tag were removed on 24 December 2026.

### Rust routes
- Declared get, create, update and delete run in Rust, without Python: `query(Order).get()`, `.create()`, `.update()`, `.delete()`.
- `vector2-server` serves HTTP/1.1, HTTP/2 and HTTP/3, and makes a development certificate.
- `vector run` hands an app that needs no Python to `vector2-server`. Install it with the `native` extra (Linux only).
- A database refusal gives the same answer in Rust as in Python.

### Fixed
- HTTP/1.1 keeps connections alive. Before, every request opened a new TLS connection.
- One address may open 128 TCP connections, not 32. Clients above the old limit were cut off.
- On stop, open TCP connections finish their current request, for at most `[limits] drain`.

### Performance and build
- The Python host runs on uvloop on Linux and macOS, with asyncio as the fallback.
- The database completion queue wakes Python less often. With profile-guided optimization (PGO), it saved 4.7% to 15.1% CPU per response in the [P71](docs/project/records/P71.md) tests, on one WSL2 machine.
- The Linux x86_64 wheel of this release is built with PGO. Its training run is not the one of P71, so its gain can differ.
- Shipped wheels have no debug info and no symbols.

### Security
- `vector2-server` refuses a manifest with missing or unknown keys, and checks the tenant in every row statement.

### Added
- `GET /openapi.json`, on in development only.
- `limit(n)` on the queries of `Repo[T]`.
- Vector Studio: live logs, a live strip, search and color. `vector pulse --follow` prints live samples.
- A 60-second guide, a shop example, and a README example that runs in the tests.
