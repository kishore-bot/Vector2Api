<p align="center">
  <a href="https://vector2api-docs.vercel.app"><img src="docs/assets/hero.svg" alt="Vector2API 2.0. Typed Python. Rust engine." width="100%"></a>
</p>

<p align="center">
  <b>A backend framework: you write simple typed Python, a Rust engine does the work.</b><br>
  <a href="https://vector2api-docs.vercel.app"><b>Documentation</b></a> &nbsp;·&nbsp;
  <a href="docs/start.md">Start</a> &nbsp;·&nbsp;
  <a href="docs/README.md">All guides</a> &nbsp;·&nbsp;
  <a href="docs/database.md">Database</a> &nbsp;·&nbsp;
  <a href="docs/modules.md">Modules</a> &nbsp;·&nbsp;
  <a href="docs/tools.md">Tools</a>
</p>

> [!IMPORTANT]
> **2.0.0b4 is a test version** and the API may still change. The stable 2.0.0 is planned for Tuesday, 5 January 2027. Until then, install the exact number: `uv pip install "vector2api==2.0.0b4"`. Without it uv and pip give you an older version that works in another way.

## From nothing to a running app

<p align="center">
  <img src="docs/assets/setup.svg" alt="vector2 new shop, vector2 check, vector2 dev, and the first answer over HTTPS" width="92%">
</p>

`vector2 dev` makes its own certificate, so `curl` needs `-k`.

## What you write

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

## An AI that knows the framework

> Not open yet: it comes with a later version. The words of the engine and an AI with your own key work today.

`vector2 check` finds what is wrong and says why. **Vector2 AI** explains it for *your* app, and answers questions with the guides of Vector2API in hand. No key, no account.

```bash
vector2 advise --allow
vector2 advise --ask "why is my /report route slow and open to everybody?"
```

| | |
| --- | --- |
| **For you** | In the terminal and in [Vector Studio](docs/vscode.md) inside VS Code |
| **For your coding agent** | The tool `advise` over MCP, for Claude Code, Cursor and others |
| **Asks first** | Nothing is sent before your yes. Never source code, rows or secrets. [Privacy](PRIVACY.md) |
| **Your choice** | Gemini, Nemotron, Claude, OpenAI, a model on your own computer, or none |

More in [the advisor guide](docs/advisor.md).

## How a request travels

<p align="center">
  <img src="docs/assets/request.svg" alt="Client, checks, your route, then database, jobs, events and AI. All in the Rust engine; Python runs only for your own code" width="100%">
</p>

A route that only hands on to the database never runs Python.

## How fast it is

The same todo API on one laptop, measured on 2 January 2027: 32 clients, server with 1 CPU, requests in a second:

| | 2.0 | Go | Spring Boot | FastAPI |
| --- | --- | --- | --- | --- |
| Read one task | 23,962 | 7,287 | 8,539 | 1,672 |
| Change a task, each app as it is written | 3,385 | 639 | 570 | 421 |
| Change a task, all with the same lock and the same wait for the disk | 605 | 639 | 570 | 421 |

2.0 locks less than the other three apps, and that makes most of the lead in writes. With 4 CPUs the reads are closer, and Spring Boot is ahead in statistics. All numbers, and where 2.0 loses: [Performance](https://vector2api-docs.vercel.app/performance.html).

## What is in it

The engine is small. Everything else is a module that you add when you need it, for example `vector2 install postgres`. A module that you do not use costs nothing.

| | |
| --- | --- |
| **Web** | [Routes, streams](docs/handlers.md), [WebSocket](docs/sessions_live.md), [uploads](docs/uploads.md), [file sharing](docs/files.md), [languages](docs/languages.md), [OpenAPI](docs/openapi.md) |
| **Data** | [PostgreSQL, SQLite, MySQL, MongoDB, Neo4j](docs/database.md), [files](docs/storage.md), [cache](docs/cache.md), [audit log](docs/audit.md), [read copies](docs/replicas.md), [row security](docs/row-security.md) |
| **Access** | [Accounts and login](docs/login.md), [login with Google, Keycloak, Entra](docs/oidc.md), [your app as a login server](docs/oauth.md), [permissions and roles](docs/roles.md), [guards](docs/guard.md), [browser sessions](docs/sessions.md), [personal data](docs/userdata.md) |
| **Background** | [Jobs and schedules](docs/jobs.md), [events](docs/events.md), [batches](docs/batches.md), [sagas](docs/sagas.md), [brokers](docs/brokers.md), [locks](docs/locks.md), [flags](docs/flags.md) |
| **AI** | [Models and agents](docs/ai.md), [RAG](docs/rag.md), [your routes as MCP tools](docs/mcp.md), [agent memory](docs/agent-memory.md), [sandbox](docs/sandbox.md), [evals](docs/evals.md), [A2A](docs/a2a.md), [tools of other MCP servers](docs/mcp_client.md), [LangChain](docs/langchain.md) |
| **Connect** | [HTTP](docs/http.md), [gRPC](docs/grpc.md), [GraphQL](docs/graphql.md), [MQTT](docs/mqtt.md), [webhooks](docs/webhooks.md), [mail, SMS, push](docs/notify.md), [payments](docs/payments.md) |
| **Tools** | [Test](docs/testing.md), [check](docs/check.md), [format](docs/format.md), [update](docs/modules.md#update), [doctor and audit](docs/doctor.md), [debugger](docs/debugger.md), [profiler](docs/profiler.md), [build](docs/build.md), [dashboard](docs/dashboard.md), [VS Code](docs/vscode.md) |

## One code base, three shapes

Start as one program and split a feature off later with `vector2 split orders`. The code stays the same; only `vector.toml` changes. See [services](docs/services.md).

## This repository

| Folder | Content |
| --- | --- |
| `engine/` | The engine that every app has |
| `modules/` | One folder for each module, with a `module.toml` that says what it needs |
| `docs/` | One page for each feature that works |
| `tests/` | Tests of served apps; Rust tests stand beside the code |

## Help and security

[CONTRIBUTING.md](CONTRIBUTING.md) says how to send a change. Report a weak point in private: [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE)
