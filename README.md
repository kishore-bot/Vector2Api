<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.png">
    <img src="docs/assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# Vector2API

**[Documentation website](https://vector2api-docs.kishoreabhi222.workers.dev/)** · [Getting started](https://vector2api-docs.kishoreabhi222.workers.dev/getting-started)

![License](https://img.shields.io/badge/license-Apache%202.0-blue?logo=apache&logoColor=white)
![Python](https://img.shields.io/badge/python-3.15-3776AB?logo=python&logoColor=white)
![Rust](https://img.shields.io/badge/rust-2024%20edition-DEA584?logo=rust&logoColor=black)
![HTTP/3](https://img.shields.io/badge/HTTP%2F3-QUIC-8A2BE2)
![Status](https://img.shields.io/badge/status-stable-brightgreen)

**Write Python. Rust serves it.** Vector2API is a Python backend framework with an HTTP/3 engine written in Rust (PyO3 and maturin). You write typed units. The engine does the network, routing, validation, JSON and database work.

> [!NOTE]
> **Stable since 1.0.0**: [what stays the same in 1.x](docs/dev/stability.md). Install it with `pip install vector2api` (Python 3.15), or build from this repository. Run on Linux. On Windows most daily commands work; see [Windows](#-windows-unsigned-build).

## ✨ Why Vector2API

| 🧩 Feature | What it means |
| --- | --- |
| 🐍 **Plain Python** | Units are `@unit` classes. Types drive validation and docs. |
| 🚀 **HTTP/3 first** | QUIC transport, parsing, routing and validation run in the Rust engine. Python runs only your unit code. |
| 🗄️ **Data built in** | `Model`, `Db`, `Repo`, PostgreSQL, SQLite, MySQL, MongoDB, audit log, soft delete |
| 🔐 **Permissions by default** | Every route states its `allow=` permission. Tenants are scoped. [Roles and rules](docs/dev/access.md) are classes, and admins can add roles while the app runs |
| 🔑 **Login included** | Sign-up, sessions, cookies, API keys, two-step login and passkeys: [Login](docs/dev/login.md) |
| 🔁 **Files and other services** | CSV, signed webhooks of Stripe and GitHub, export and erase of a person, SMS and push: [Integrations](docs/dev/integrations.md) |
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

New here? Follow the [60-second getting-started guide](docs/dev/getting-started.md), then the [tutorial](docs/dev/tutorial.md): a small app with login and roles. Coming from an older version: [upgrade to 1.0](docs/dev/upgrade-to-1-0.md). Coming from FastAPI, use the [migration guide](docs/dev/from-fastapi.md). The [shop example](examples/shop/README.md) uses the same typed `Model` for persisted rows and API responses.

To build from this repository instead, on Linux or WSL:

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

## 🪟 Windows (unsigned build)

The Windows wheel is not signed yet. Most daily commands work on Windows, and the rest need Linux (use WSL).

| Command | On Windows | Notes |
| --- | --- | --- |
| `vector new` | Works | Writes the app and its `.venv` |
| `vector dev` | Works | Reloads when a file changes. Stops cleanly with Ctrl+C |
| `vector run` | Works with one worker | Several workers need Linux (set `workers = 1`) |
| `vector test` | Works | `--database` needs Linux |
| `vector call` | Works | Also with `--load` |
| `vector check`, `explain`, `config` | Works | |
| `vector doctor` | Works | Says what needs Linux |
| `vector db`, `vector jobs` | Needs a PostgreSQL server | Refuse with one clear line without `[database]`; not yet tested against a server on Windows |
| `vector profile` | Needs Linux | |
| `vector mcp`, `vector guard`, `vector pulse` | Needs Linux | |
| `vector build --native` (`vector2-server`) | Needs Linux | |
| AI sandbox for tool code | Needs Linux | Refuses unless `allow_weak=True` |

Use WSL for anything marked "Needs Linux". On Windows the wheel is **unsigned**: Windows may warn about it, and Smart App Control or a company policy can block the engine file (`vector2._native`). `vector doctor` says whether the engine loads.

Run `vector doctor` to see what this computer can do.

## 📚 Documentation

| Doc | For |
| --- | --- |
| 🌐 [Documentation website](https://vector2api-docs.kishoreabhi222.workers.dev/) | The same guides in the browser, with search |
| 📘 [Developer docs](docs/dev/README.md) | Building apps: config, routes, data, storage, jobs, AI, protocols, CLI, testing |
| 🧩 [All features](docs/dev/features.md) | Every part on one page, with a tested sample |
| 🤖 [AI tool guide](docs/ai/README.md) | AI coding tools: rules, recipes, MCP and Guard flow |
| 🧭 [llms.txt](llms.txt) and [llms-full.txt](llms-full.txt) | Machine-readable index and full text |
| 🧩 [VS Code extension](editors/vscode/README.md) | Editor support and Vector Studio |
| 📈 [Performance](docs/dev/performance.md) | Measured numbers, with their limits |
| 🔁 [Coroutines and Flow](docs/dev/coroutines-and-flow.md) | `StateFlow`, `SharedFlow` and the Flow operators, with a Kotlin table |

<details>
<summary>📐 Design docs for contributors (01 to 12, status, phases)</summary>

| Doc | Topic |
| --- | --- |
| [START.md](docs/project/START.md), [PHASES.md](docs/project/PHASES.md) | How work starts, status of every phase |
| [01-vision](docs/project/01-vision.md) | Problem and research |
| [02-architecture](docs/project/02-architecture.md) | Layers and crates |
| [03-performance](docs/project/03-performance.md) | Targets and benchmark method |
| [04-developer-api](docs/project/04-developer-api.md) | Units, query, command, job, stream |
| [05-engine](docs/project/05-engine.md) | Low-level engine design |
| [06-coroutines](docs/project/06-coroutines.md) | Scopes, deadlines, Flow |
| [07-transport](docs/project/07-transport.md) | QUIC, HTTP/3, later protocols |
| [08-orm](docs/project/08-orm.md) | Automatic ORM |
| [09-config-security](docs/project/09-config-security.md) | Config, secrets, auth |
| [10-cli-mcp-guard](docs/project/10-cli-mcp-guard.md) | CLI, MCP, agents |
| [11-pulse-testing](docs/project/11-pulse-testing.md) | Traces, profiler, tests |
| [12-packages-release](docs/project/12-packages-release.md) | Packages and release |
| [IDEAS](docs/project/IDEAS.md) | Every idea from the notes, mapped to a phase |
| [P05](docs/project/records/P05.md) | First local speed screening on WSL2 |

</details>

## 📈 Speed

The same todo API, measured on one laptop with 32 clients. One CPU for the server, requests per second:

| Work | Vector2API 1.0.0 | Go | FastAPI | Spring Boot |
| --- | ---: | ---: | ---: | ---: |
| One task with all its parts, declared route | **28,770** | 7,639 | 1,739 | 9,113 |
| Statistics, Python handler and SQL | 6,554 | 6,544 | 1,715 | **10,188** |
| Create a task, all with the same lock | 374 | **550** | 403 | 482 |

> [!IMPORTANT]
> Reads that you declare are answered by Rust and are fast. Statistics and writes with equal locks are not faster than Go or Spring Boot. One laptop shows how servers compare, not what your hardware does. All numbers, the method and where we lose: [Performance](docs/dev/performance.md).

## 🗺️ The API in one file

> [!NOTE]
> This example runs as written: [tests/test_readme.py](tests/test_readme.py) starts it against PostgreSQL in every test run.

<!-- tested: tests/test_readme.py runs the next python block -->
```python
from dataclasses import dataclass
from typing import Literal

from vector2 import Conflict, Db, Model, command, contract, key, query, scope, unit


class Order(Model, tenant=True):       # every read and write sees one tenant
    id: int = key()
    tenant_id: str                     # filled from the caller
    product: str
    quantity: int
    state: Literal["open", "done"] = "open"


@dataclass
class NewOrder:
    product: str
    quantity: int


@dataclass
class Summary:
    product: str
    mails: list[str]


@unit
class Stock:
    def __init__(self):
        self.levels = {"pen": 5}       # private: other units cannot see it

    @contract                          # other units may call this; no route
    async def reserve(self, product: str, quantity: int) -> None:
        if self.levels.get(product, 0) < quantity:
            raise Conflict(f"only {self.levels.get(product, 0)} left")
        self.levels[product] -= quantity


@unit
class Mail:
    @contract
    async def history(self, order: int) -> list[str]:
        return [f"order {order} received"]


@unit                                  # /orders, from the class name
class Orders:
    db: Db                             # injected by type
    stock: Stock                       # only Stock's contract
    mail: Mail

    # Native lane: Rust serves it, no Python per request.
    recent = query(Order, allow="orders.read").where(Order.state == "open").newest().page(100)

    @command(allow="orders.create")    # write: validated, one transaction
    async def create(self, new: NewOrder) -> Order:
        await self.stock.reserve(new.product, new.quantity)
        return await self.db.add(Order.of(new))

    @query(path="/{id}/summary", allow="orders.read")
    async def summary(self, id: int) -> Summary:
        async with scope(deadline="2s") as s:   # both run at once
            order = s.start(self.db.get(Order, id))
            mails = s.start(self.mail.history(id))
        return Summary(order.value.product, mails.value)
```

## 🤝 Contributing

Read [contributing](docs/dev/contributing.md). Do not commit secrets. Keep changes small.

> [!NOTE]
> AI tools: read [AGENTS.md](AGENTS.md) first, then [docs/ai/README.md](docs/ai/README.md).

## 📄 License

Apache License 2.0. See [LICENSE](LICENSE).
