<p align="center">
  <img src="docs/assets/hero.svg" alt="Vector2API 2.0. Write Python. Rust serves it." width="100%">
</p>

<p align="center">
  <b>A backend framework: you write simple typed Python, a Rust engine does the work.</b><br>
  <a href="docs/start.md">🚀 Start</a> &nbsp;·&nbsp;
  <a href="docs/README.md">📚 All guides</a> &nbsp;·&nbsp;
  <a href="docs/database.md">🗄️ Database</a> &nbsp;·&nbsp;
  <a href="docs/modules.md">🧩 Modules</a> &nbsp;·&nbsp;
  <a href="docs/tools.md">🛠️ Tools</a>
</p>

> [!IMPORTANT]
> **2.0.0b1 is a test version** and the API may still change. Install it with its exact number: `uv pip install "vector2api==2.0.0b1"`. [PyPI](https://pypi.org/project/vector2api/#history) shows whether it is out. The stable version is 1.0.0.

## 🚀 From nothing to a running app

<p align="center">
  <img src="docs/assets/setup.svg" alt="vector2 new shop, vector2 check, vector2 dev, and the first answer over HTTPS" width="92%">
</p>

`vector2 dev` makes its own certificate, so `curl` needs `-k`.

## ✍️ What you write

```python
from dataclasses import dataclass

from vector2 import App, query, unit


@dataclass
class Hello:
    message: str


@unit
class Greetings:
    @query(public=True)
    def hello(self) -> Hello:
        return Hello("hello")


app = App(Greetings)
```

`GET /greetings/hello` answers `{"message":"hello"}`. The types check what comes in and describe what goes out. Without `public=True` a caller must be signed in.

A database query is a normal function. It is read once at the start; for a request its Python body never runs:

```python
class Notes:
    @db
    def titled(self, title: str) -> list[Note]:
        return find(Note, where=[Note.title == title], order=Note.id, limit=10)
```

## ⚡ How a request travels

<p align="center">
  <img src="docs/assets/request.svg" alt="Client, checks, your route, then database, jobs, events and AI. All in the Rust engine; Python runs only for your own code" width="100%">
</p>

A route that only hands on to the database never runs Python.

## 🧩 What is in it

The engine is small. Everything else is a module that you add when you need it, for example `vector2 install postgres`. A module that you do not use costs nothing.

| | |
| --- | --- |
| 🌐 **Web** | [Routes, streams](docs/handlers.md), [WebSocket](docs/sessions_live.md), [uploads](docs/uploads.md), [languages](docs/languages.md), [OpenAPI](docs/openapi.md) |
| 🗄️ **Data** | [PostgreSQL, SQLite, MySQL, MongoDB, Neo4j](docs/database.md), [audit log](docs/audit.md), [read copies](docs/replicas.md), [row security](docs/row-security.md), [files](docs/files.md) |
| 🔐 **Access** | [Permissions and roles](docs/roles.md), [guards](docs/guard.md), [browser sessions](docs/sessions.md), [personal data](docs/userdata.md) |
| ⏱️ **Background** | [Events](docs/events.md), [batches](docs/batches.md), [sagas](docs/sagas.md), [brokers](docs/brokers.md), [locks](docs/locks.md), [flags](docs/flags.md) |
| 🤖 **AI** | [Agent memory](docs/agent-memory.md), [sandbox](docs/sandbox.md), [evals](docs/evals.md), [A2A](docs/a2a.md), [MCP tools](docs/mcp_client.md), [LangChain](docs/langchain.md) |
| 🔌 **Connect** | [HTTP](docs/http.md), [gRPC](docs/grpc.md), [GraphQL](docs/graphql.md), [MQTT](docs/mqtt.md), [webhooks](docs/webhooks.md), [mail, SMS, push](docs/notify.md), [payments](docs/payments.md) |
| 🛠️ **Tools** | [Test](docs/testing.md), [check](docs/check.md), [format](docs/format.md), [doctor and audit](docs/doctor.md), [profiler](docs/profiler.md), [dashboard](docs/dashboard.md), [VS Code](docs/vscode.md) |

## 🏗️ One code base, three shapes

Start as one program and split a feature off later with `vector2 split orders`. The code stays the same; only `vector.toml` changes. See [services](docs/services.md).

## 📁 This repository

| Folder | Content |
| --- | --- |
| `engine/` | The engine that every app has |
| `modules/` | One folder for each module, with a `module.toml` that says what it needs |
| `docs/` | One page for each feature that works |
| `tests/` | Tests of served apps; Rust tests stand beside the code |

## 🤝 Help and security

[CONTRIBUTING.md](CONTRIBUTING.md) says how to send a change. Report a weak point in private: [SECURITY.md](SECURITY.md).

## 📄 License

[Apache-2.0](LICENSE)
