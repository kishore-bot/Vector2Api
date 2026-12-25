# ⚙️ Config

All settings live in `vector.toml` at the project root. Each section is read through a typed class, so a wrong type or value is refused before the app starts. A section or key that nothing uses is also an error (it is usually a typo).

## 📄 The main sections

```toml
[app]
name = "shop"

[server]
host = "127.0.0.1"
port = 8443
workers = 1

[database]
name = "shop"
kind = "postgres"        # or "sqlite", "mysql", "mongodb"
user = "app"             # required for every kind except sqlite

[flavors.release.server]
workers = 2              # what is different in release
```

| Section | Main keys (defaults) |
| --- | --- |
| `[app]` | `name` (`"app"`) |
| `[server]` | `host` (`127.0.0.1`), `port` (`8443`), `workers` (`1`), `cert`, `key`, `websocket_origins`, `webtransport_port`, `http_tcp` (`false`), `grpc`, `graphql`, `graphql_introspection`, `openapi` (on in dev: `GET /openapi.json`, see [routing and web](routing-and-web.md)), `native` (`true`: `vector run` may use `vector2-server`, see [CLI](cli.md#which-server-vector-run-starts)), `loop` (`"uvloop"`, see below) |
| `[auth]` | `issuer`, `audience`, `algorithms`, `jwks_uri`, `ca`, `clock_skew`, `refresh_interval`, `max_age`, `tenant_claim` (`tenant`), `user_claim` (`sub`), `permissions_claim` (`permissions`) |
| `[database]` | `name`, `kind`, `user`, `password`, `host`, `port` (`5432`), `tls` (`auto`), `ca`, `pool` (`30`), `replicas`, `replica_max_lag`, `allow_admin_sql`, `encryption_key` and `old_encryption_keys` (secrets, see [data](data.md#encrypted-fields)), `statement_timeout`, `transaction_timeout`, and cache settings |
| `[events]` | `live_readers` (`64`), `live_readers_per_tenant` (`16`) |
| `[pulse]` | `enabled` (`false`), `sample_every`, `slow_ms` (`100`), `capacity` (`256`), `persist` (`true`), `retention` (`2048`) |
| `[shape]` | `kind`: `monolith`, `modular` or `services` ([project shapes](project-shapes.md)) |
| `[flags]` | Feature flags, see below |
| `[cors]`, `[session]`, `[compression]`, `[uploads]`, `[http_client]` | Web features, see [routing and web](routing-and-web.md) |
| `[security]` | `headers` (`true`), `hsts_seconds` (one year, none in dev; `0` is off), `hsts_subdomains` (`false`), `referrer_policy` (`"no-referrer"`), `frame_options` (`"DENY"`), `content_security_policy` (none) |
| `[proxy]` | `trusted`: the networks of your proxies (none), `header`: `"x-forwarded-for"` or `"forwarded"` |
| `[etag]` | `enabled` (`false`): an ETag for every GET query |
| `[health]` | `timeout` (`2`): seconds for each check of `/ready` |
| `[metrics]` | `enabled` (`false`), `path` (`"/metrics"`), `token` (secret), `allow` (this machine), `public` (`false`) |
| `[login]` | Only secrets: `key`, `previous`, `data`, `previous_data`. The options stand in the code: [login](login.md#all-options-of-login) |
| `[password_reset]` | `url`: your page for a new password |
| `[storage]`, `[mail]`, `[mqtt]`, `[otel]`, `[ftp]`, `[files]`, `[geo]`, `[brokers]` | Add-on sections, see their pages |

> [!NOTE]
> `[server] grpc` and `graphql` need `http_tcp = true`. The app refuses to start otherwise.

> HTTP/1.1 on the TCP listener uses keep-alive. `[limits] idle_timeout` (`30` seconds) is also the longest wait between two requests on one connection. A connection answers 1,000 requests, then its last answer says `Connection: close`. On stop, `[limits] drain` (`10` seconds) lets open connections finish their current request; the listener takes no new connection from the first moment.

### The event loop

`[server] loop` picks the asyncio event loop of the Python host: `"uvloop"` (the default) or `"asyncio"`. `vector run`, `vector dev`, `vector jobs`, `vector profile` and `vector test` (so also `@scenario`) use it. Under plain `pytest`, `@scenario` reads only `VECTOR_LOOP`.

- `"uvloop"` runs [uvloop](https://pypi.org/project/uvloop/) on Linux and macOS. It is installed with Vector2API there, and `vector new` copies it into the project's `.venv`. It is the same asyncio API, so asyncio libraries work unchanged.
- When uvloop cannot be imported, or on another system, the standard asyncio loop runs, and one line on stderr says why.
- `"asyncio"` always runs the standard loop.
- Windows always runs asyncio's `SelectorEventLoop`, whatever the setting.
- One difference was found: uvloop's `asyncio.create_subprocess_exec` refuses `process_group=`. Use `start_new_session=True`, which works on both loops.
- The environment variable `VECTOR_LOOP` (`uvloop` or `asyncio`) wins over the setting, for example `VECTOR_LOOP=asyncio vector test` to compare.

## 🎚️ Flavors: dev, uat, release

Three flavors: `dev`, `uat` and `release` (`FLAVORS` in `python/vector2/config/settings.py`).

- Put differences under `[flavors.<name>.<section>]`.
- The flavor comes from the environment variable `VECTOR_FLAVOR`. Without it, the flavor is `dev`.
- A provider can be for some flavors only, such as a fake payment in `dev`: see [dependency injection](dependency-injection.md), the flavors section.
- `vector dev` and `vector run` set it. `vector run --flavor release` is the default for `run`.
- Some rules are stricter in `release`. For example, the metrics `public` option and private HTTP client targets are refused there.

```toml
[flavors.release.database]
pool = 50

[flavors.release.flags]
beta_checkout = 0
```

Compare flavors:

```sh
vector config show --flavor uat
vector config diff dev release
vector config explain shop.currency --flavor release
vector config check               # the rules of every flavor, no app start
```

## 🚩 Feature flags

```toml
[flags]
new_search = true          # on for every caller
beta_checkout = 25         # on for 25 of every 100 users, the same users each time
```

```python
from vector2 import flag

if await flag("new_search"):
    ...
```

An override can be set for one tenant or one user at runtime. A user's override wins over the tenant's, and the tenant's wins over the default. Each change goes to `on_change`, so the app can write it to the audit log (`python/vector2/config/flags.py`).

## 🧾 Your own settings

Settings for your code are a class with `@settings`:

```python
from typing import Literal

from vector2.config.settings import settings


@settings("shop")
class Shop:
    currency: Literal["EUR", "USD"]
```

With `[shop]` in `vector.toml`, units and providers ask for `Shop` by type. In a test, pass an instance: `App(..., provide=[Shop("EUR")])`. Values must be typed. A `Secret` field comes from the vault.

Note: the section is `[shop]` in `vector.toml`, and `@settings` reads that section, so use the same name in both places.

## 🔐 Secrets and the vault

Secret values are **not** in `vector.toml`. They are stored encrypted in `secrets.toml` (`python/vector2/config/vault.py`). The names are in the open, so `secrets.toml` belongs in Git. Keys are per flavor.

```sh
vector secrets init --flavor dev            # make the key of a flavor
vector secrets set shop.api_key             # asks for the value (or reads standard input)
vector secrets list --flavor dev            # names only
vector secrets remove shop.api_key
```

Key changes:

| Command | Use |
| --- | --- |
| `vector secrets rekey` | New key, and encrypt everything again |
| `vector secrets rotate` | New key. The old key still opens values until `retire` |
| `vector secrets retire` | Remove the old keys, once every value has the new key |

The key file can be given with the environment variable `VECTOR_KEY_FILE`.

In code, a secret field is a `Secret` inside a `@settings` class. It shows itself as redacted, and only `reveal()` gives the text. The value comes from the vault under the same name (`shop.api_key`):

```python
from vector2 import Secret
from vector2.config.settings import settings

@settings("shop")
class Shop:
    api_key: Secret   # from the vault, never from the code
```

> [!WARNING]
> A `Secret` written in the code is refused at startup. Never put a key in `vector.toml` or in Python.

## 🔑 Environment

| Variable | Meaning |
| --- | --- |
| `VECTOR_FLAVOR` | Which flavor to read (`dev`, `uat`, `release`) |
| `VECTOR_KEY_FILE` | The vault key file |
| `VECTOR_LOOP` | The event loop (`uvloop`, `asyncio`); wins over `[server] loop` |
| `VECTOR_TOKEN` | Token for `vector call` (instead of `--token`) |
