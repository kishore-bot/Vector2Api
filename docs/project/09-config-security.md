# 09 Config and security

Phases: P15, P16 (config, vault), P24 to P26 (security). Related: [08-orm.md](08-orm.md), [10-cli-mcp-guard.md](10-cli-mcp-guard.md).

## `vector.toml` (P15)

One file next to the app. No `config.py`, no `.env`.

```toml
[app]
name = "shop"

[server]
port = 8443

[limits]
max_inflight = 500

[shop]
currency = "EUR"

[flavors.release.server]
host = "0.0.0.0"
workers = 4
cert = "/etc/shop/cert.pem"
key = "/etc/shop/key.pem"

[flavors.release.shop]
page = 50
```

A class reads a section of your own. Units and providers ask for it by its type:

```python
@settings("shop")
class ShopSettings:
    currency: Literal["EUR", "USD"]
    page: Annotated[int, Range(1, 100)] = 20

@unit
class Shop:
    settings: ShopSettings
```

| Rule | Detail |
| --- | --- |
| Checked before the start | Same types and limits as a request body. The error names the section, the key and the flavor |
| Typos | A section or key that nothing uses is an error |
| `[limits]` | The fields of `Limits`. The file wins over `App(limits=...)` |
| In a test | `App(Shop, provide=[ShopSettings("EUR")])` or `App(Shop, config={"shop": {...}})` |
| Secrets | Never in this file. They go into the vault (P16) |

## Flavors

| Flavor | Purpose | Started by | Certificate |
| --- | --- | --- | --- |
| dev | Local work, hot reload | `vector dev` | Made for this computer |
| uat | Acceptance | `vector run --flavor uat` | From `[server]`, required |
| release | Production | `vector run` | From `[server]`, required |

A flavor changes single values, all others stay. Anything else that loads the app, such as `python` or a test, gets `dev`, or what `VECTOR_FLAVOR` says.

- `vector config show --flavor release` prints every setting and where it comes from.
- `vector config diff dev release` prints what differs.
- `vector check` checks every flavor that the file names.

UAT and release refuse fixed tokens. Migrations need review outside dev.

## Database (P17)

```toml
[database]
name = "shop_dev"
user = "shop"

[flavors.release.database]
name = "shop"
host = "db.internal"
```

| Key | Default | Meaning |
| --- | --- | --- |
| `host`, `port` | `127.0.0.1`, 5432 | Or the folder of a Unix socket |
| `password` | none | From the vault: `vector secrets set database.password` |
| `tls` | `auto` | Always, except on this computer. `off` turns it off |
| `ca` | the system's | A file with the certificates to trust |
| `pool` | 30 | Maximum per worker **per database server**, including each replica |
| `cache_entries` | 256 | Worker-local query cache entry limit (1 to 65,536) |
| `cache_bytes` | 8,388,608 | Estimated payload budget in bytes (1 to 1,073,741,824) |
| `cache_max_ttl` | 300 s | Longest allowed cache duration (0.001 to 86,400 seconds) |
| `replicas` | [] | Up to 32 distinct standby addresses, default port 5432 |
| `replica_max_lag` | 1 s | Maximum observed WAL backlog age (0 to 3,600 seconds) |
| `wait` | 2 s | For a free connection |
| `statement_timeout` | 5 s | For one statement |

uat and release do not start with the database of dev. The check compares host, port and name in the file, so it cannot see that two names lead to the same server.

### Optional replica reads and caching (P22, built)

```toml
[database]
name = "shop"
user = "shop"
host = "db-main"
replicas = ["db-read-1:5432", "db-read-2"]
replica_max_lag = 1
```

Each replica inherits credentials, database name, TLS policy, CA, pool size and timeouts.
Each session defaults to read-only, including after a reset. The application login can
check receiver presence and WAL positions without superuser privileges. A reachable primary
in the replica list is a startup error. An unreachable standby starts out unavailable.
The primary must be reachable. Configuring replicas alone never enables replica reads.
Caching is also opt-in on each `db.all` call.

## Secret vault (P16)

```bash
vector secrets init --flavor release              # makes the key, once
vector secrets set shop.api_key --flavor release  # asks for the value
vector secrets list --flavor release              # names only
```

```python
@settings("shop")
class ShopSettings:
    api_key: Secret              # from the vault, never from vector.toml
    page: int = 20

self.settings.api_key.reveal()   # the only way to the text
```

| Rule | Detail |
| --- | --- |
| Storage | `secrets.toml` next to `vector.toml`. Names in the open, values encrypted with AES-256-GCM (`ring`). It belongs into Git, so a change of a secret is a reviewed commit |
| Keys | One for each flavor in `.vector/keys/`, which Git ignores. A server gets its key as a file, named by `VECTOR_KEY_FILE` |
| Bound to its place | A value opens only under its own name and flavor. It cannot be copied from release to dev |
| Entry | Asked for, or read from standard input. Never an argument, because others can see those |
| Missing | The app does not start, and the message says which command helps. `vector check` finds missing and unused ones in every flavor, without a key |
| Redaction | `Secret` prints as `<REDACTED>`. Values from the vault are also replaced in log messages and tracebacks, as they are and in the form that addresses use |
| Answers and addresses | A `Secret` in an answer is an error 500, not a leak. As a path or query parameter it is refused at the start. In a body it suits a password |
| New key | `vector secrets rekey --flavor release` encrypts everything again. Change the secrets too when the old key was seen by others |
| Detection | Scanner flags secrets in source and config (P26) |
| External stores | Cloud secret manager or KMS as optional provider (after Linux) |

Redaction cannot see a secret that the app changed first, for example cut or encoded in another way, values below 4 characters, and what a library puts into `extra` fields of a log record.

## Authentication (P24)

The client signs in with its provider and sends one bearer access token. Vector
provides no login page or token issuance. Give the API a dedicated audience.

```toml
[auth]
issuer = "https://accounts.example.org"
audience = "orders-api"
algorithms = ["RS256"]
tenant_claim = "tenant"
user_claim = "sub"
clock_skew = 0
refresh_interval = 300
max_age = 900
```

By default the worker uses the issuer's OpenID configuration, checks the returned
issuer and fetches its JWKS. Set `jwks_uri` to skip discovery. Both endpoints
must use HTTPS. Only configuration or the issuer's own discovery document may
select another key host. Its TLS certificate must match that host. Redirects
and token-supplied keys or key URLs are refused. Set `ca` to a
trusted CA file relative to vector.toml for private providers. Startup needs a
valid response. A failed refresh leaves the last good keys usable only up to
`max_age` seconds since installation, even if the provider stays down. Set
`max_age` above `refresh_interval`, up to 86400 seconds. Unknown key IDs can
trigger an early refresh, with a cooldown of the smaller of 10 seconds and
`refresh_interval` per worker. The request that discovers a missing key gets 401.
An empty eligible set revokes all keys.

Rust verifies every protected request, including native pages. Allow RS256,
ES256 or both. Tokens need `kid`, a matching signature, exact `iss`, the API
in `aud`, integer `exp`, and nonempty subject and tenant strings. An optional
`nbf` must be an integer when present. Unknown noncritical header fields are
ignored. The verifier refuses `crit`, `jku`, `jwk`, `x5u` and `x5c`. Clock skew
(0–60 seconds) applies only to `nbf`. Expiration is strict. Tokens are capped
at 8192 bytes and never cached. Key sets have at most 64 keys and provider
responses at most 256 KiB. Bad credentials get the same 401.

Both claim settings select literal top-level keys, including URL names such as
`https://orders.example.org/tenant`. For Entra, for example, use `tenant_claim = "tid"`
and `user_claim = "oid"`. The original `sub` remains mandatory. Choose a stable,
unique user identifier within each tenant. Handlers receive the selected values
as `caller.tenant` and `caller.user_id`.

Standard Amazon Cognito access tokens without `aud` are unsupported. Vector
never substitutes `client_id`. [AWS documents a resource binding option](https://docs.aws.amazon.com/cognito/latest/developerguide/amazon-cognito-user-pools-using-the-access-token.html)
that can add `aud`. Such tokens still need all required claims. Local signed
fixtures exercise provider claim shapes, without certifying any live deployment.

Each identifier has a 256-byte limit. With tenant limits enabled,
each worker tracks up to 4096 distinct tenants for its lifetime and returns
429 to additional tenants. Fixed `App(tokens=...)` callers are for dev and
tests only and cannot be mixed with a configured provider.

Later in the same line: OAuth 2.0 security practice (RFC 9700), DPoP (RFC 9449), passkeys (WebAuthn), MFA, session and token revocation. These are listed in [IDEAS.md](IDEAS.md) with phases.

## Authorization and tenants (P25)

Set `permissions_claim` in `[auth]` to a literal claim name. The default is
`permissions`. A provider may send an array of strings or a space-separated
string such as `"orders:read orders:create"`. No claim gives no permissions.
The limit is 64 names of up to 256 UTF-8 bytes each, without whitespace or
control characters. A malformed permission claim invalidates the token.
Development callers can pass a tuple as the third argument of `Caller`.

```python
class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str
    amount: int

@unit
class Orders:
    db: Db

    recent = query(Order, allow="orders:read").newest().page(20)

    @command(allow="orders:create")
    async def create(self, amount: int) -> Order:
        return await self.db.add(Order(amount=amount))
```

Rust checks the exact, case-sensitive permission before validating parameters
or calling a handler, stream or native page. Invalid credentials get 401.
Valid credentials missing the required permission get 403. Public routes
cannot declare permissions. A missing or foreign row gets the same 404 for
a keyed operation. Optional lookups return None and lists omit foreign rows.
The application trusts the provider to assign permissions. Local role and
attribute policy tables and per-user rate limits remain future work.

Tenant models require the verified caller even when the handler does not
request a Caller argument. See [tenant operations](08-orm.md#tenant-operations-p25)
for reference checks, maintenance scope and raw SQL restrictions.

## SQL safety (P26)

`db.sql(t"...")` binds values separately. Rust checks the resulting statement
with PostgreSQL 18's scanner and parser via pg_query. One SELECT, INSERT,
UPDATE or DELETE is allowed. UPDATE and DELETE need a WHERE clause, including
inside a CTE, unless the caller explicitly passes `allow_all=True`. A condition
like `WHERE true` still matches every row. Use the ORM for routine writes.

Unknown syntax, functions, types and operators outside the supported set are
refused. This includes file access, remote connections, sleeps, advisory locks
and session changes. The limits are 32 KiB, 1,024 tokens and nesting depth 24.
Newer PostgreSQL syntax may be refused. In a database with registered tenant
tables, both SQL entry points still require the audited `with unscoped():`
context. Never expose this context or the internal driver to untrusted code.

`await db.admin_sql(t"SHOW server_version")` requires a verified caller with
`db:admin`. Set `allow_admin_sql = true` under `[database]` to enable it in
UAT or release. Dev enables it by default and can explicitly disable it.
Admin mode adds selected SHOW settings, EXPLAIN without ANALYZE and selected
diagnostics. It retains statement and function restrictions. The audit log
records the route, caller, tenant and outcome of every attempt and omits SQL
and bound values.

Both modes refuse writes to `pg_catalog`, `information_schema`, `pg_toast`,
temporary TOAST schemas and unqualified `pg_*` relations. Only admin mode can
read those relations. PostgreSQL's parsed identifiers are checked, including
quoted and Unicode-escaped names in nested queries.

For a reference such as `n.version`, the guard checks that `version` is a
column. This applies to both handwritten names and model column interpolations.
For base relations the guard adds identifier-only CTEs that PostgreSQL binds
when it prepares the query. PostgreSQL reuses the prepared statement per
connection and binds both the query and its proofs again when the statement is
invalidated. The driver keeps up to 256 prepared statements per connection.
The guard's syntax cache holds 128 statements keyed by SQL text and both flags.
A separate identifier-only prepare is used for parenthesized statements and
when a recursive CTE could shadow a proof's source. No savepoint is added inside
an open transaction. A PostgreSQL binding error aborts that transaction.
A guard refusal before PostgreSQL leaves the transaction open.

Column resolution is limited to 32 checks per statement. Use a distinct table
alias and bare `alias.column` syntax, or use the same schema and table in the
column reference and the unaliased FROM item. A CTE or subquery can expose
columns with `SELECT *` from a single base relation, or name its projected
columns. Aggregated `count(*)` has the output name `count`. For more complex
sources, list and name the columns explicitly. Composite field access such as
`(n).version` is refused.

Use `vector db doctor` to check for superuser, CREATEROLE or CREATEDB privileges.
Give the app role only the required privileges, keep its search path and
schemas trusted, and set statement timeouts. Schema changes that introduce a
new object ahead of a previously resolved relation in the search path can
change how an unqualified relation resolves. Use schema-qualified relations in
handwritten SQL and keep schema creation and migrations in a separate role.
Parsing also cannot determine what a view, trigger or overloaded function will
execute. For application-defined routines the app does not need, use
`REVOKE EXECUTE ON FUNCTION app.routine(argument_type) FROM PUBLIC, app_role`.
Review inherited grants and use `ALTER DEFAULT PRIVILEGES FOR ROLE migration_role
REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC` for future routines owned by the
migration role. Grant execution individually to roles that need it.

## Security scanner (P26)

`vector check` works offline. It scans Python files under the target directory
and its top-level vector.toml and pyproject.toml. Hidden directories, common
build and dependency directories and symlinks are skipped. As with other
wiring checks, loading the app can execute project code. Keep imports offline.

| Code | What to review |
| --- | --- |
| SEC001 | SQL assembled with formatting or concatenation. Bind values with t-strings. |
| SEC002 | Embedded credentials. Rotate them and use the vault. |
| SEC003 | Routes without an explicit public declaration or permission. |
| SEC004 | Disabled or weak transport and login checks. |
| SEC005 | Dynamic HTTP destinations. Validate hosts and redirects against an allowlist. |

These checks recognize common patterns and can miss indirect flows or flag
trusted destinations. Findings include a location and remedy without matched
values. Suppress a reviewed finding on the same line or immediately above it
with a standalone comment such as
`# vector: ignore[SEC002] because This test uses only a synthetic credential.`

Run `vector audit` separately to check known vulnerabilities online. It sends
public package names, ecosystems and versions from uv.lock and Cargo.lock to
[OSV](https://google.github.io/osv.dev/post-v1-querybatch/). Private registry
and local dependencies are skipped. A failed request means the audit is incomplete.

## Transport security

TLS 1.3 only. 0-RTT only for `query`. Certificates: local for dev, supplied for release.

## Crypto rules

Use audited libraries only (for example `rustls`, `ring` or `aws-lc-rs`, chosen and version-checked when used). No custom crypto. TLS uses the hybrid post-quantum key exchange X25519MLKEM768 (FIPS 203) since [P89](records/P89.md). Post-quantum signatures (FIPS 204, 205) are after Linux.

## Not built now

Sandboxed extensions (WASM), mutual TLS service mesh, hardware key storage. See [IDEAS.md](IDEAS.md).
