<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/logo-dark.png">
    <img src="../assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# 📚 Vector2API developer docs

> [!NOTE]
> Vector2API is stable since 1.0.0: see [what stays the same](stability.md). Install it with `pip install vector2api`, or build from this repository (see [Getting started](getting-started.md)).

Vector2API is a Python backend framework. You write units (classes) in Python. A Rust engine serves them over HTTP/3, and does the network, routing, validation, JSON and database work.

Read these pages with search on the [documentation website](https://vector2api-docs.kishoreabhi222.workers.dev/).

## 🧭 Pages

| Page | What you learn |
| --- | --- |
| [🚀 Getting started](getting-started.md) | The 60-second path: install, `vector new`, `vector dev`, first call, first route, tests |
| [🧑‍🏫 Tutorial](tutorial.md) | A task app with login, roles, search and totals, step by step |
| [🧩 All features](features.md) | Every part on one page, with a short sample of each |
| [🧷 What stays the same](stability.md) | The names, commands and settings that keep working in every 1.x |
| [⬆️ Upgrade to 1.0](upgrade-to-1-0.md) | What to change in an app of 0.4.0 or 0.3.0 |
| [Version 0.4.0](upgrade-to-0-4.md) | What came with 0.4.0, and the steps from 0.3.0 |
| [🛒 Shop example](../../examples/shop/README.md) | One app with tenants, a database, migrations, a contract call and tests |
| [From FastAPI](from-fastapi.md) | Migrate an order service one route at a time |
| [🧱 Project shapes](project-shapes.md) | `monolith`, `modular` and `services` layouts |
| [⚙️ Config](config.md) | `vector.toml`, flavors `dev`, `uat`, `release`, secrets and the vault |
| [🌐 Routing and web](routing-and-web.md) | Units, routes, CORS, uploads, sessions, compression, outgoing client, metrics, security headers, proxies, field rules, ETag, health, static files |
| [🔐 Roles and rules](access.md) | Roles, rules on rows, roles that admins add while the app runs |
| [💉 Dependency injection](dependency-injection.md) | Providers found by type, constructors, names, interfaces, replace in tests, lists, flavors |
| [🔁 Coroutines and Flow](coroutines-and-flow.md) | `StateFlow`, `SharedFlow`, `combine`, `zip`, `debounce`, `retry`, with a Kotlin table |
| [🗄️ Data](data.md) | `Model`, `Db`, `Repo`, PostgreSQL, SQLite, MySQL, MongoDB, audit, soft delete |
| [Relation loading](data.md#a-row-with-its-children-load) | Fetch a typed row and its child rows together |
| [Sums, pages, search, encryption](data.md#-sums-pages-saves-search-secrets) | `db.group`, `db.page`, `db.save_by`, `Searchable()`, `Encrypted()` |
| [📦 Storage](storage.md) | Local, S3, GCS, Azure, share links, WebDAV, tus, FTP and SFTP |
| [⏱️ Background](background.md) | Jobs, schedules, sagas, outgoing webhooks, brokers |
| [🤖 AI and MCP](ai-and-mcp.md) | MCP server, guard, agent memory, evals, sandbox, `vector agent` |
| [🔌 Protocols](protocols.md) | A2A, AG-UI, JSON-RPC, AuthZEN, OpenTelemetry, CloudEvents, AsyncAPI, MQTT, OGC |
| [🔌 CSV, webhooks, personal data, SMS and push](integrations.md) | Files in and out, signed calls of Stripe and GitHub, export and erase of a person, messages |
| [🔑 Login](login.md) | Sign-up, tokens, cookies, API keys, two-step login, passkeys, forgot password |
| [💸 Payments](payments.md) | x402 paid calls (HTTP 402), AP2 mandates, the fake facilitator tests |
| [🖥️ CLI](cli.md) | Every `vector` command and its flags |
| [🧩 VS Code](vscode.md) | The editor extension and Vector Studio |
| [🧪 Testing](testing.md) | `vector test`, `TestApp`, `expect`, `scenario` |
| [📈 Performance](performance.md) | Measured numbers, and what they do and do not prove |
| [🚀 Releasing](releasing.md) | Signed Windows wheel, build attestations, the secret and variable names, how to verify |
| [📦 Publishing](publishing.md) | The PyPI upload workflow, the one-time Trusted Publisher setup, TestPyPI first |
| [🤝 Contributing](contributing.md) | Repository layout, build, rules |

> [!TIP]
> AI coding tools should read [`docs/ai/README.md`](../ai/README.md) instead. It is short and written for them.

## 🗺️ How the pages fit

```mermaid
flowchart LR
    A[vector.toml] --> B[App]
    C[Units in features/] --> B
    B --> D[Rust HTTP/3 engine]
    D --> E[Db / Storage / Jobs / AI]
```
