# Settings

Settings live in `vector.toml`, next to `app.py`. Each `[section]` is a table of
keys. The engine reads the sections below. Your classes read the others.

## Your own section

A class with `@settings("name")` is filled from `[name]`. It becomes a frozen
dataclass, and a unit asks for it by its type.

```toml
[app]
name = "shop"

[shop]
currency = "EUR"
```

```python
from typing import Annotated, Literal

from vector2 import App, Range, query, settings, unit


@settings("shop")
class ShopSettings:
    currency: Literal["EUR", "USD"]
    page: Annotated[int, Range(1, 100)] = 20


@unit
class Shop:
    config: ShopSettings

    @query(public=True)
    def currency(self) -> str:
        return self.config.currency

    @query(public=True)
    def page(self) -> int:
        return self.config.page


app = App(Shop)
```

```http
GET /shop/currency -> 200 "EUR"
GET /shop/page -> 200 20
```

The rules are the same as for bodies ([types.md](types.md)). A wrong or missing
key stops the app before it serves:

```text
error: vector.toml [shop]: currency: must be one of: EUR, USD
error: vector.toml [shop]: currency: is required
error: vector.toml [shop]: foo: is not a known field
error: vector.toml has [other], but nothing uses it. Remove it, or give the app a class with @settings("other")
```

`app`, `flavors`, `limits`, `security` and `server` belong to the engine; a class
cannot read them.

## Flavors

`[flavors.NAME.SECTION]` changes single values for one flavor. `NAME` is `dev`,
`uat` or `release`; another name is refused.

```toml
[flavors.uat.shop]
currency = "USD"
page = 50
```

## Where a setting comes from: `vector2 config`

Run these in the folder of `vector.toml`. The app is not started, nothing is asked
over the network, and no secret is printed.

| Command | What it says |
| --- | --- |
| `vector2 config show [--flavor F]` | Every setting of a flavor and where its value comes from |
| `vector2 config explain SECTION.KEY [--flavor F]` | One setting in every layer |
| `vector2 config diff F1 F2` | The settings that differ between two flavors |
| `vector2 config check [--flavor F] [--json]` | The rules of the engine for each flavor; exit code 1 on a broken one |

Without `--flavor` it is `dev`; `check` without it looks at `dev` and at every
flavor that the files name.

The sources are the default, `vector.toml` with its line, `[flavors.F...]`, the
environment variable (`VECTOR_LOOP` wins over `server.loop`) and the vault.

```text
server.port = 9100  (from flavor, vector.toml line 14, flavor uat)
  default:  8443
  file:     9000  (vector.toml line 2)
  flavor:   9100  (vector.toml line 14)
  env:      no environment variable changes this setting now
  vault:    not set
```

- The engine knows the defaults of its own sections. For a section of your app or
  of a module it shows what the files say, and says so. `vector2 check` imports the
  app and checks those.
- `limits` that the code sets with `App(limits=...)` are not seen.
- Printed as `<REDACTED>`: every value of the vault; a value of the files whose
  name says secret (`password`, `token`, `key`, `secret`, `dsn`, `authorization` and
  the like); and an address or text that carries a password under any name. A
  secret under an ordinary name, with no such form, cannot be recognised: put
  secrets into the vault.
- `diff` does not compare two vault values: it says that each flavor has its own.
- `check` opens the vault of each flavor to judge the strength of its secrets, so
  a flavor whose key is not on this computer is an error. No value is printed.

## The engine's sections

Keys that are not in the file keep their default.

```toml
[app]
name = "app"                 # the name of the app

[server]
host = "127.0.0.1"
port = 8443                  # 0 to 65535
workers = 1                  # 1 to 64 processes on one port
# cert = "certs/server.pem"  # no default; uat and release need cert and key
# key = "certs/server.key"
http_tcp = false             # also serve HTTP/1.1 and HTTP/2 over TCP
errors = "vector"            # or "problem" (RFC 9457)
loop = "vector2loop"         # or "uvloop", "asyncio", see below
log = "text"                 # or "json": one object per line, see logs.md
```

**`loop`** says what runs your `async` code. You need not set it:

| Value | What it is | Default on |
| --- | --- | --- |
| `vector2loop` | Our own, part of the engine: asyncio's loop with its hot parts in Rust | Linux, Windows |
| `uvloop` | The package uvloop; on Windows Python's own runs instead | macOS |
| `asyncio` | The one of Python, the slowest | - |

The same code runs on all three. Choose another one when a library has trouble with
the default, and [tell us](report.md). `VECTOR_LOOP=uvloop` tries it once without a
change of the file. On macOS `vector2loop` is a trial.

```toml
[limits]
max_connections = 10000
tcp_connections = 1024
tcp_connections_per_address = 256
max_streams_per_connection = 100
max_inflight = 1024
max_live = 64                # live connections at once
session_send_messages = 64   # messages that wait for one client of a @session
session_send_bytes = 1048576 # and their bytes
max_queue = 4096             # requests that wait for Python
max_wait = 5                 # seconds a request may wait for Python
tenant_burst = 20
max_header_bytes = 16384
max_body_bytes = 1048576     # larger bodies get 413 E_TOO_LARGE
handshake_timeout = 10
idle_timeout = 30
request_deadline = 30
write_timeout = 10
drain = 10
max_work = 64               # runs of work of modules (jobs, events) at once in one worker
max_states = 1024           # keys of @state at once in one worker
state_readers = 256         # readers of one key of @state
once_hours = 24             # @command(once=True): how long an Idempotency-Key is kept
once_answer_bytes = 262144  # and the largest answer it keeps (at most 8 MiB)
once_key = 255              # the longest Idempotency-Key, 1 to 255; a longer one is a 400
slow_step = 0.1              # calls that block longer are logged; 0 turns this off
```

`max_memory`, `tenant_inflight` and `tenant_rate` have no default: they are off.

```toml
[pools]
blocking = 32                # threads of @on(blocking), see threads.md
cpu = 8                      # and of @on(cpu); the default is the number of cores
```

```toml
[imports]
lazy = ["pandas"]            # libraries that are loaded at their first use, see injection.md
```

```toml
[security]
headers = true               # the headers below on every answer
hsts_seconds = 31536000      # 0 in dev, one year otherwise
hsts_subdomains = false
referrer_policy = "no-referrer"
frame_options = "DENY"       # or "SAMEORIGIN"
# fresh = ["money:send=5m"]  # these permissions need a recent login (login.md)
# content_security_policy = "default-src 'self'"   # one line, ASCII
```

A header that a handler sets itself is left as it is.

Without `http_tcp = true` only HTTP/3 over UDP is served, so `curl` cannot reach
the server.

## `[session]`: sessions in a cookie

Read only by an app with a [`CookieSession`](cookie_sessions.md).

```toml
[session]
age = "7d"          # 1 minute to 90 days, counted from the last save
same_site = "lax"   # or "strict"
```

Its secrets are `session.key` (32 characters or more, needed in every flavor)
and `session.previous_key`.

## `[cache]`: a server that workers and machines share

```toml
[cache]
kind = "redis"
url = "rediss://cache.internal:6379"
prefix = "shop"
```

`@cached` then has a second level on it, and `[limits] rates = "redis"` counts
the rates of routes there for all machines: [cache.md](cache.md) lists the keys
and what is promised. The password is the secret `cache.password`. Do not give a
settings class of your own the name `cache` with `kind = "redis"`.

## Workers and certificates

`workers = 2` starts two processes on the port. `run` prints
`listening on https://127.0.0.1:8463 (HTTP/3, HTTP/2 and HTTP/1.1, 2 workers)`.
A worker that stops is started again.

`dev` makes its own self-signed certificate in `.vector`. `uat` and `release`
need PEM files for `cert` and `key`, relative to `vector.toml`. Without them,
`run` refuses to start:

```text
error: cannot start release, a rule is broken: server.cert: set cert and key in [server]. Only dev makes its own certificate (vector.toml line 4)
```

## Secrets

A field of type `Secret` is read from `secrets.toml`:

```python
from vector2 import Secret, settings


@settings("mail")
class MailSettings:
    password: Secret
```

`secrets.toml` keeps the names in the open and the values encrypted. Each flavor
has its own key in `.vector/keys/`, which must not be committed. A server reads
its key from the file named by `VECTOR_KEY_FILE`.

In a new app, make the key of a flavor once, before its first secret:

```bash
vector2 secrets init --flavor dev
```

```text
made the key for dev: /home/you/shop/.vector/keys/dev.key
Keep a copy in a safe place: without it the secrets of dev are lost. Never commit it
```

`.vector/` gets its own `.gitignore`, so Git does not see the key. `init` never
writes over a key, and it makes none when `secrets.toml` already holds values of
that flavor: a new key could not open them, so copy the key from a colleague or
the server.

Store a value with this command. It asks for the value and does not show it:

```bash
vector2 secrets set mail.password --flavor dev
```

```text
stored mail.password for dev in secrets.toml
```

`vector2 secrets list` shows the names, never the values. `vector2 secrets
remove mail.password` takes one out. Without `--flavor` each of them uses `dev`.

A key that leaked, or one that is more than a year old (the start says so, and still
starts), gets a new one:

```bash
vector2 secrets rotate --flavor release   # a new key, every secret sealed again
vector2 secrets retire --flavor release   # later: removes the old key
```

`rotate` keeps the old key beside the new one, in `.vector/keys/release.retired`, so
nothing stops half way. Bring both files and `secrets.toml` to every server, start each
again, then run `retire` and remove the `.retired` file on the servers too. The new key
does not undo a leak: whoever has the old key and an old `secrets.toml` can read the
values in it, so change those passwords as well.

A missing secret stops the app before it serves, with the command to run:

```text
error: MailSettings needs the secret mail.password. Use `vector2 secrets set mail.password --flavor dev`
```

Do not put a secret in `vector.toml`: the engine refuses it there.

Back to [start.md](start.md).
