# ⚡ Vector2API

![License](https://img.shields.io/badge/license-Apache%202.0-blue?logo=apache&logoColor=white)
![Python](https://img.shields.io/badge/python-3.15-3776AB?logo=python&logoColor=white)
![Rust](https://img.shields.io/badge/rust-2024%20edition-DEA584?logo=rust&logoColor=black)
![HTTP/3](https://img.shields.io/badge/HTTP%2F3-QUIC-8A2BE2)
![Status](https://img.shields.io/badge/status-alpha-orange)

**Write Python. Rust serves it.** Vector2API is a Python backend framework with an HTTP/3 engine written in Rust (PyO3 and maturin). You write typed units. The engine does the network, routing, validation, JSON and database work.

> [!WARNING]
> **Alpha.** Not on PyPI yet. Build from this repository. Builds run on Linux; on Windows use WSL.

## ✨ Why Vector2API

| 🧩 Feature | What it means |
| --- | --- |
| 🐍 **Plain Python** | Units are `@unit` classes. Types drive validation and docs. |
| 🚀 **HTTP/3 first** | QUIC transport, parsing, routing and validation run in the Rust engine. Python runs only your unit code. |
| 🗄️ **Data built in** | `Model`, `Db`, `Repo`, PostgreSQL, SQLite, MySQL, MongoDB, audit log, soft delete |
| 🔐 **Permissions by default** | Every route states its `allow=` permission. Tenants are scoped. |
| ⏱️ **Background work** | Durable jobs, cron schedules, sagas with undo, signed webhooks |
| 📦 **Storage** | Local disk, S3, GCS and Azure behind one `Storage` API |
| 🤖 **AI-ready** | MCP server, Guard for agents, reviewed change proposals, evals, sandbox |
| 🔌 **Many protocols** | OpenAPI, AsyncAPI, JSON-RPC, A2A, AG-UI, CloudEvents, OpenTelemetry, MQTT, OGC |
| 🛠️ **One CLI** | `vector new`, `dev`, `check`, `test`, `db`, `jobs`, `secrets`, `call` and more |

## 🏗️ Architecture

```mermaid
flowchart LR
    Client[🌍 Client] -->|HTTP/3 over QUIC| Engine[🦀 Rust engine]
    Engine -->|typed calls| Units[🐍 Python units]
    Units --> Db[(🗄️ Db / Repo)]
    Units --> Storage[📦 Storage]
    Units --> Jobs[⏱️ Jobs]
    Units --> AI[🤖 AI gateway / MCP]
```

## 🔄 Request flow

```mermaid
sequenceDiagram
    participant C as 🌍 Client
    participant E as 🦀 Rust engine
    participant U as 🐍 Unit
    participant D as 🗄️ Database
    C->>E: HTTP/3 request
    E->>E: Parse, check limits and types
    E->>U: Call the operation with the verified Caller
    U->>D: Read or write, scoped to the tenant
    D-->>U: Rows
    U-->>E: Typed answer
    E-->>C: JSON response
```

## 🚀 Quick start

```sh
# from this repository, on Linux or WSL
uv sync                      # builds the Rust engine and installs dependencies
uv run vector new my_shop    # writes the app and its .venv
cd my_shop
source .venv/bin/activate
vector dev                   # serve, reload on change
```

In a second terminal:

```sh
vector call Hello.greet name=Ana     # calls the route over HTTP/3
```

Your first unit (`features/hello/unit.py`):

```python
from vector2 import query, unit

from features.hello.schemas import Greeting


@unit
class Hello:
    @query(public=True)
    async def greet(self, name: str = "world") -> Greeting:
        return Greeting(f"Hello, {name}!")
```

> [!TIP]
> Start with the [getting-started guide](docs/dev/getting-started.md). It covers config, routes and tests step by step.

## 📚 Documentation

| Doc | For |
| --- | --- |
| 📘 [Developer docs](docs/dev/README.md) | Building apps: config, routes, data, storage, jobs, AI, protocols, CLI, testing |
| 🤖 [AI tool guide](docs/ai/README.md) | AI coding tools: rules, recipes, MCP and Guard flow |
| 🧭 [llms.txt](llms.txt) and [llms-full.txt](llms-full.txt) | Machine-readable index and full text |
| 🧩 [VS Code extension](editors/vscode/README.md) | Editor support and Vector Studio |
| 📈 [Performance](docs/dev/performance.md) | Measured numbers, with their limits |

Design and status (for contributors): [START.md](.vector2docs/START.md), [PHASES.md](.vector2docs/PHASES.md), [IDEAS](.vector2docs/IDEAS.md). Phase evidence: [P05](.vector2docs/records/P05.md).

## 📈 Speed: what we know

> [!IMPORTANT]
> The speed comparison with Go is **blocked (P47)**. These are WSL2 development numbers, not a final claim.

| Lane | Result (WSL2, 64 clients) |
| --- | --- |
| 🦀 Native, in memory | about **52k req/s** (Go HTTP/3 reference: about **19k**) |
| 🐍 Python, in memory | about **33k req/s** |
| 🐘 Python + PostgreSQL | **slower than Go** at 1 and 8 clients |

Python uses about **2x** the memory of the Go reference. See [performance](docs/dev/performance.md) for the full context.

## 🗺️ Planned API

> [!NOTE]
> This is the planned shape. It does not run yet.

```python
@unit                                  # /orders, from the class name
class Orders:
    db: Db                             # injected by type
    stock: Stock                       # another unit's public contract
    mail: Mail

    # Native lane, no Python. Only the caller's own tenant.
    recent = query(Order).where(Order.tenant == Caller.tenant).newest().page(100)

    @command(allow="orders:create")    # write: validated, one transaction
    async def create(self, new: NewOrder) -> Order:
        await self.stock.reserve(new.product, new.quantity)
        return await self.db.add(Order.of(new))

    @query
    async def summary(self, id: int) -> Summary:
        async with scope(deadline="2s") as s:
            order = s.start(self.db.get(Order, id))
            mails = s.start(self.mail.history(id))
        return Summary(order.value, mails.value)
```

## 🤝 Contributing

Read [contributing](docs/dev/contributing.md). Do not commit secrets. Keep changes small.

> [!NOTE]
> AI tools: read [AGENTS.md](AGENTS.md) first, then [docs/ai/README.md](docs/ai/README.md).

## 📄 License

Apache License 2.0. See [LICENSE](LICENSE).
