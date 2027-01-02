# Changes

What is new, and what you must know before you update. The newest version is at the top.
When versions come and how long they get corrections: [SECURITY.md](SECURITY.md) and
[Releases & support](https://vector2api-docs.vercel.app/releases.html). The stable 2.0.0 is
planned for 5 January 2027.

## 2.0.0b4

### New

- **[`vector2 update`](docs/modules.md#update)** brings the engine and all modules to the
  newest version, with their lines in `pyproject.toml`. Before, the modules stayed old when
  only `vector2api` was updated. `vector2 check` now warns of such a module, and
  `vector2 install` adds nothing beside it.
  From 2.0.0b3: `uv pip install "vector2api==2.0.0b4"`, then `vector2 update`.

### Faster

- **PostgreSQL, many rows with an owner** (`add([...])` of rows that point to another table):
  the server made a new plan at each run, and looked through the whole list again for each row.
  Now it keeps the plan. 5,000 rows took 283 ms and take 37; a list without rows is not sent.
- **SQLite:** a command takes the one writer with its first statement, not before, and the next
  command stands behind its commit. Before, both waited for ways between threads. In our test
  on Linux this gave 10 % more writes.
- **Reads that follow each other** go to PostgreSQL as one statement also when a later one has
  a value of its own, such as `get(Project, id)` and then a count up to a date. The order of
  the errors stays: "not found" comes before a bad value of the next read. In our test such a
  page answered 49 % more requests with 1 CPU and 10 % more with 4.
- All numbers, also where other servers are faster:
  [Performance](https://vector2api-docs.vercel.app/performance.html).

### Repaired

- **Locks:** with 64 or more calls waiting for a lock, its holder could neither renew nor
  release it and lost it in the middle of the work; other locks got no answer. In each
  process only the first who waits asks the database now. A lock that the database confirmed
  too late is given back, and is not held for nobody until its time is up.
- **AI quota:** with 65,536 users in the table each call of a new one took 12 ms, in which no
  other AI call got on.
- **HTTP/1.1, a body or headers that are too large:** a client that sends everything before it
  reads got a broken connection in place of the answer 413 or 431. The server now reads on for
  a moment after such an answer, and drops what comes: until the client is done, or silent for
  2 seconds, at most eight times `max_body_bytes` and as long as a request may take.
- **Windows:** an `async` test with `Client(app)` stopped with a bare `NotImplementedError`. The
  message now says which loop to take, and [the guide](docs/testing.md#pytest) shows it for
  pytest-asyncio. `C:\data\app.db` in `"..."` in `vector.toml` now says how to write the path.
- **Windows, port 0:** the start could end with "no free port", when the system offered only
  ports that Windows keeps back. Other ports are tried now.
- `vector2 remove` left the lines of a module in a group of `pyproject.toml`.
- `vector2 install` wrote a second line for a module that was already in a group of
  `pyproject.toml`, such as `dev`.

## 2.0.0b3

A test version, for everybody who tries 2.0. It closes security holes of 2.0.0b2, so please
update. Update all processes of an app together, and run `vector2 migrate` first.

### Before you update

- **Events.** The table `v2_events` has a new column. An app with the module `events` does not
  start before `vector2 migrate` ran. In a split app each service is now a reader of its own
  at the broker: Kafka and Redis read from the beginning once.
- **RabbitMQ in a split app.** A plain `receive` stops the start, because the services would
  share the messages. Write a list for each service:
  [`[rabbitmq.receive_of]`](docs/services.md#stored-events).
- **Anthropic.** Its new API takes no `temperature`. A call with one is refused with 422
  before anything is sent.
- **OIDC with `user_claim = "email"`.** A token that does not say that the address is proven
  is refused. Microsoft Entra never says it: `require_email_verified = false`.
- **Work that nobody runs** stops the start, with a message: a `@job` with a schedule, a
  `@listen`, a `@webhook` and others in a class that the app does not make. Before, it was
  silently lost. So do rules of other libraries in `Annotated`, which were ignored.
- **`vector2 dev`** runs the start hooks of the new version while the old one still serves.
  For a hook that must be alone: [`@on_start(alone=True)`](docs/dev.md).
- **Login.** Removing API keys and passkeys needs a login of the last 5 minutes.
- **Streams.** A `@stream` or a long download is broken off when its caller logs out or
  loses the permission, and 15 minutes after the token ran out.
- **A full cookie session** gives 422 `E_SESSION_FULL` and not 500.
- **PostgreSQL** ends a transaction after `transaction_timeout` (10 seconds) with 503.
- **MQTT.** The lock files are in `.vector/mqtt` of the app. Stop the old processes first.
- **Cron.** The time zone rules are those of 2026f: times change in Cuba, Moldova, Morocco and
  parts of Canada.
- **`/openapi.json`, `/docs` and `/metrics`** are closed outside `dev` until you open them.
- **Connection headers.** HTTP/2 and HTTP/3 refuse headers such as `Connection` that do not
  belong there, and a `Host` that is not the server.

### New

- **Your app as the login server of other apps:** the module [`oauth`](docs/oauth.md), with
  OAuth 2.0 and OpenID Connect. For apps on a phone, partner websites, AI agents, scripts
  and devices without a browser.
- **Your app signs in to another service by itself:** `issuer` and `client_id` in
  [`[http.NAME]`](docs/http.md#your-app-signs-in-by-itself).
- **[`vector2 build`](docs/build.md)** makes one file of your app for a server, with its own
  Python, a service for systemd and nothing that is not needed: `vector2 install build`.
- **Our own event loop, vector2Loop,** is the default on Linux, Windows and macOS.
  `[server] loop` chooses `uvloop` or `asyncio` in its place.
- **API keys** can hold permissions that come from a role, and lose them with the role.
- **`Sorted()`**: text in the order of people, the same on every database.
- **`vector2 dev`** keeps the old version when a start hook fails, such as for a database that
  is down for a moment.
- **Debugger:** F5 in VS Code, `vector2 dev --debug`, and the way of a request.
- **`@on(blocking)`, `@on(cpu)`, `[pools]`, `scope()`, `lazy=True`** and operators for `Flow`.
- **`vector2 connect`** prepares a project for Claude Code, Codex, Cursor, Copilot and
  Antigravity.
- **Typed answers** work with all three AI providers.
- **Python 3.13 and 3.14** beside 3.15.
- **`vector2 check`** says more, such as a `@query` that writes.

### Repaired

- **Security:** two-step login could be passed by adding a passkey or a key; a storage link of
  one entry worked for another; a lock of WebDAV worked for other users; uploads and
  WebDAV could pass their quota at the same moment; some keys and secrets in addresses
  reached logs and the AI advisor; hidden fields left the app in some answers; a page could
  talk to Studio in VS Code; erasing a person left rows with row security; an open
  `@stream` went on for up to an hour after "log out everywhere" or a lost permission; an
  answer to somebody signed in by a cookie did not tell caches that it is private; code of
  the sandbox stood in the list of processes; one tenant could take every seat for links.
- Connections were cut after 15 minutes, a rename could delete a file, a takeover of many
  migrations that was stopped could not go on.
- On Windows more than 500 connections of Python stopped the loop.
- Code in the sandbox could go on alone when the server was killed in the moment it started.
- Ctrl+C in the moment an app was declared could be lost, or told as a mistake of the app.
- SQLite: a database that was closed and made new at once, as tests do, could answer "disk I/O
  error": its last connection closed late.
- A handler that never returns kept the server from ever stopping. It is ended after the time
  of a clean stop, and the log names the handler while it hangs.
- One tenant could use only a quarter of `max_inflight` at a time, also on a server with no
  other tenant. The shares count now when the server is busy, over HTTP/3 too.
- In the container each process translated the library of Python again at its start: 0.5 s,
  now 0.1 s. Take the new `Containerfile` of `vector2 new`.
- A link to reset a password was lost when the server was too busy to use it. Payments above
  2^64 units with a mandate were refused. A finished upload kept some of its parts.

### Inside

Newer libraries: tokio 1.55, hyper, serde_json 1.0.158, cap-std 4, and `jiff` in our own
code in place of `chrono`, which nobody looks after any more.
