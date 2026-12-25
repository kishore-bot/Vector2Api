# 03. Small core, easy add-ons

**Status: After Linux.** Today one install brings almost everything. Optional extras exist only for some parts, for example LangChain and LangGraph (P49).

## The idea

The core stays small and fast. Everything else is an add-on that one command adds.

```text
vector add storage        # S3, GCS, Azure or local files
vector add ai             # model gateway, token limits
vector add rag            # pgvector search, sources, citations
vector add grpc graphql   # more transports
```

## What is in the core

| In the core | Why |
| --- | --- |
| HTTP/3, HTTP/2, HTTP/1.1, TLS | Every app needs a transport |
| Units, injection, contracts | The programming model |
| PostgreSQL driver, ORM, migrations, `Repo[T]` | Every app needs data |
| Settings, secrets, flavors | Every app needs config |
| Permissions, tenants, SQL guard | Safe by default |
| Jobs, events, cache | Most apps need them, and they use the same database |
| Pulse, `vector explain`, the CLI | Seeing what happens |

## Add-ons

| Add-on | Brings | Status |
| --- | --- | --- |
| `ai` | Model gateway, token ledger, quotas, tool approval | Built (P49), as an add-on: New |
| `langchain` | LangChain and LangGraph adapters | Built (P49, optional extra) |
| `rag` | pgvector retrieval, sources, citations | Built (P50), as an add-on: New |
| `mcp` | MCP server and client | Built (P27 to P30, P49) |
| `grpc`, `graphql` | More transports | Built (P40, P42), as add-ons: New |
| `realtime` | WebSocket, WebTransport, SSE, rooms | Built (P38) |
| `storage` | S3, GCS, Azure, local disk | New, see [07](07-data-and-storage.md) |
| `mysql`, `sqlite`, `mongo` | More databases | New, see [07](07-data-and-storage.md) |
| `mail` | SMTP | Planned (P52) |
| `files` | HTTPS and WebDAV file sharing | Planned (P51) |
| `mqtt`, `geo` | MQTT 5, PostGIS, OGC API | After Linux (P56) |
| `csv`, `webhooks`, `userdata`, `notify` | CSV files, signed calls, a person's data, SMS and push | Built (P95) |
| `login` | Accounts, tokens, API keys, two-step login, passkeys, password reset | Built (P97) |
| `otel` | OpenTelemetry export | After Linux (P55) |
| `broker` | Kafka, RabbitMQ, NATS, Redis for the event relay | New |

## What `vector add` does

1. Adds the extra to `pyproject.toml` (for example `vector2api[storage]`) and installs it into the project's `.venv`.
2. Adds a commented section to `vector.toml` with safe defaults for each flavor.
3. Adds secret names (never values) to `secrets.toml` when the add-on needs them.
4. Prints what changed and how to undo it.

It never changes app code. `vector remove storage` undoes it, and refuses while code still uses the add-on.

## Rules for add-ons

- An add-on uses only the public API of the core. No private hooks.
- Licenses: MIT, Apache-2.0, BSD or ISC. Others only with an owner decision, as with MPL-2.0 and PSF-2.0 for the LangChain extra (P49).
- The Rust engine stays one wheel. Native parts of add-ons load only when the add-on is used.
- An app without an add-on pays nothing for it: no import, no memory, no startup time. Each add-on proves this with a test.
