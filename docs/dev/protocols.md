# 🔌 Protocols

Every operation of your app is typed and has a permission. The protocol modules expose the **same** operations in other formats. None of them is a second copy of your logic.

| Protocol | Module | Status |
| --- | --- | --- |
| HTTP/3 (REST: GET and POST routes) | Rust engine, `vector2.api` | ✅ Main transport |
| OpenAPI, Postman, Bruno, Proto, GraphQL export | `vector export` | ✅ Export |
| gRPC | `[server] grpc = true` | 🧪 Needs `http_tcp = true` and the `grpc` extra |
| GraphQL | `[server] graphql = true` | 🧪 Needs `http_tcp = true` and the `graphql` extra |
| JSON-RPC 2.0 | `vector2.protocols.jsonrpc` | ✅ Code |
| A2A (agent-to-agent) | `vector2.protocols.a2a`, `agent_card` | ✅ Code |
| AG-UI (agent UI events) | `vector2.protocols.agui` | ✅ Code |
| A2UI (declarative UI) | `vector2.protocols.a2ui` | ✅ Code (validation) |
| NLWeb | `vector2.protocols.nlweb` | ✅ Code |
| OASF, UTCP | `vector2.protocols.oasf`, `utcp` | ✅ Code |
| AuthZEN | `vector2.authz.authzen` | ✅ Client |
| OpenTelemetry | `vector2.observe.otel` | ✅ Code (OTLP) |
| CloudEvents | `vector2.events.cloudevents` | ✅ Code |
| AsyncAPI 3.0 | `vector2.api.asyncapi`, `vector export --asyncapi` | ✅ Export |
| MQTT 5 | `vector2.mqtt`, `[mqtt]` | 🧪 Needs a client library, see the warning below |
| OGC API Features | `vector2.ogc` | ✅ Code |
| PostGIS geometry | `vector2.geo` | ✅ Code |

> [!NOTE]
> "✅ Code" means the module and its tests exist. Check the tests in `tests/` for how each is wired into an app.

## 🧰 Policy: one declaration, many protocols

`vector2.protocols.policy` turns declared operations into a `Policy` that the protocol modules share. Each `Operation` has a name, a schema from its types, and a permission. Calls that are not allowed raise `PolicyDenied`. Results are bounded in size before they leave.

## 🧾 JSON-RPC

`vector2.protocols.jsonrpc.Rpc` serves JSON-RPC 2.0 requests. `operations_methods(policy)` gives two methods: `operations.list` and `operations.call`. Malformed requests get the standard JSON-RPC error codes.

## 🤝 A2A and the agent card

- `vector2.protocols.agent_card.AgentCard` describes the agent, its skills and capabilities.
- `agent_card_unit(card, path="/.well-known")` serves it as a unit.
- `vector2.protocols.a2a` has `card(...)`, `A2AServer` and `A2AClient` for task exchange between agents.

## 🖥️ AG-UI

`vector2.protocols.agui.run(policy, operation, arguments, caller, ...)` runs an operation and returns its AG-UI events as a list, in order. It never raises; a denied or invalid call becomes a `RUN_ERROR` event. `sse_frame` and `websocket_text` encode them for Server-Sent Events or WebSocket.

## 🧩 A2UI

`vector2.protocols.a2ui.validate(description, operations=...)` checks a declarative UI description that an agent sends. It rejects unknown nodes and operations that are not declared.

## 🔎 NLWeb, OASF and UTCP

- `nlweb_unit(path="/nlweb")` serves a natural-language question over a retrieval operation (`ask_operation`, permission `rag:search` by default).
- `oasf.record(...)` describes an agent record for OASF.
- `utcp.manual(policy, caller, base_url=...)` builds a UTCP tool manual.

## 🔐 AuthZEN

`vector2.authz.authzen.PolicyClient` asks an external policy decision point (PDP) whether a subject may do an action. Use it when permissions live outside the app.

## 📡 OpenTelemetry

`vector2.observe.otel` turns Pulse records into OTLP traces (`trace_spans`, `otlp_traces`) and metrics (`otlp_metrics`). `Exporter` sends them. Trace context uses the W3C `traceparent` header only; `tracestate` is not handled (`vector2.observe.trace_context`).

## ☁️ CloudEvents

`vector2.events.cloudevents` builds, validates and converts CloudEvents, in structured or binary mode:

```python
from vector2.events import cloudevents

event = cloudevents.build("order.created", "/shop", {"order": 7})
headers, body = cloudevents.to_structured(event)   # (headers, body)
```

`CloudEventRelay` connects them to the event bus. Events have a maximum size (`max_bytes`).

## 📘 AsyncAPI and OpenAPI

```sh
vector export openapi
vector export postman
vector export bruno
vector export proto
vector export graphql
vector export --asyncapi        # AsyncAPI 3.0 description of the events
```

`vector docs` writes `docs/api.md`, a Markdown description of the app made from its code (see [CLI](cli.md)).

## 🛰️ MQTT

`vector2.mqtt` is an MQTT 5 bridge over TLS, with a durable inbox and outbox and per-tenant topic prefixes. Settings are in `[mqtt]`:

```toml
[mqtt]
host = "broker.internal"
port = 8883
tls = true
client_id = "shop"
keepalive = 60
session_expiry_seconds = 86400
```

Secrets: `vector secrets set mqtt.password`.

> [!WARNING]
> The MQTT transport needs a client library. The code says `pip install 'vector2api[mqtt]'`, but **`pyproject.toml` declares no `mqtt` extra yet**. Install the client library yourself until the extra is added.

## 🗺️ OGC API Features and geo

`vector2.ogc.api.ogc_unit(exposures, path="/ogc")` serves collections, items and conformance as OGC API Features. `vector2.geo` has the geometry types (`Point`, `LineString`, `Polygon`, `BBox`), GeoJSON conversion, and PostGIS query helpers (`intersects`, `within_distance`, `in_bbox`).

## 🔗 gRPC and GraphQL

```toml
[server]
http_tcp = true
grpc = true
graphql = true
graphql_introspection = false   # true only for development
```

Install the extras first: `uv sync --extra grpc --extra graphql`. `graphql_introspection` needs `graphql = true`.

## 🔌 Connect to other AI services

Declare each remote service in `vector.toml`. Nothing is sent at startup. The first call lists the tools
and checks every pin.

```toml
[connect.weather]
kind = "mcp"                          # "mcp", "a2a" or "utcp"
url = "https://weather.example/mcp"   # HTTPS only, no credentials
tools = ["forecast"]                  # the allow list is required
pins = { forecast = "sha256:..." }    # one digest per tool
timeout = 5                           # seconds, at most 30
parallel = 4                          # calls in flight at once, per worker, at most 16
token = "WEATHER_TOKEN"               # the NAME of a vault secret, never the value
version = "auto"                      # A2A only: "auto" (from the agent card), "1.0" or "0.3"
```

Use the field like any other dependency. The call returns `Result(data, text)`:

```python
from dataclasses import dataclass
from vector2 import Caller, query, unit
from vector2.ai.connect import Connections

@dataclass
class Forecast:
    city: str
    temp: int

@dataclass
class Trip:
    city: str
    temp: int

@unit
class Trips:
    connect: Connections

    @query(allow="trips.plan")
    async def plan(self, caller: Caller, city: str) -> Trip:
        answer = await self.connect.call("weather", "forecast", {"city": city}, into=Forecast)
        return Trip(city, answer.data.temp)
```

- `text` is the text answer (MCP text content, A2A text parts), at most 32768 characters.
- `data` is the structured answer. With `into=SomeDataclass` it is checked by the framework's type check and
  becomes an instance of that class. A text-only answer with `into` is refused.

**Pins.** Run `vector connect pins weather`. Review the listed tool descriptions, then paste the displayed `pins = {...}` line into `vector.toml`. Each SHA-256 pin covers the tool name, the whole description (up to 8,192 characters), and the input schema. The app fetches and checks the tool definitions before exposing schemas and immediately before every call. A changed definition blocks the call until you review it and update the configured pin. A missing pin stops the app at startup. If an older UTCP pin covered a description longer than 1,024 characters, review the complete description and replace that pin.

**MCP.** The client first sends the 2026-07-28 stateless envelope. A server that refuses it (error -32022 or
-32601, or HTTP 400, 404 or 405) gets the `initialize` handshake with 2025-11-25 (2024-11-05, 2025-03-26 and
2025-06-18 are accepted too). The session id from the server is sent back on each request, at most 128
printable ASCII characters, and is never logged. `tools/list` follows `nextCursor`: at most 8 pages, 256 tools,
and a cursor of at most 256 characters. `Connections.protocol("weather")` tells which version a connection uses.

**Input schemas.** The client checks a small JSON Schema subset: `type` (also a list), `properties`,
`required`, `additionalProperties`, `items`, `enum`, `const`, `anyOf`, `minimum`, `maximum`,
`exclusiveMinimum`, `exclusiveMaximum`, `minLength`, `maxLength`, `minItems`, `maxItems`, local `$ref` to
`#/$defs/NAME` (at most 8 steps), and `format` for `date`, `date-time` and `uuid`. Annotations are not checked
(`title`, `description`, `default`, `examples`, `$comment`, `$schema`). `pattern` and any other `format` are
forwarded to the server and not run here. **Any other keyword, an external or missing `$ref`, or nesting
deeper than 12 refuses the tool** when it is listed, so nothing passes as checked by mistake. A value is
checked in at most 20000 steps, so a recursive schema cannot run away.

**A2A.** `version = "auto"` reads the card: 1.0 when an interface with the JSONRPC binding has
`protocolVersion` 1.x, 0.3 when the card has `protocolVersion` 0.3.x. An explicit `version` overrides the card.
Each message has a text part (a plain agent reads it) and a data part `{operation, arguments}` (our own
agents read it). A task or a direct message is accepted, with text or data parts. A task that is not completed
is an error.

**Proof.** `tests/proof/connect_interop.py` starts the official `mcp` 2.x and `a2a-sdk` 1.x servers as child
processes (set `VECTOR_INTEROP_PYTHON` to the SDK venv) and calls them through an `App`.

Limits: `parallel` counts the calls in flight in one worker. The caller's own token is never sent. Calls are
not retried. Inside an `@agent` run, each call uses one tool from the run's budget. Use
`connect.invoke_for(local_invoke, local_names=[...])` as the `invoke` of `@agent`, so local and remote tools
share one list. Not supported: MCP sampling, elicitation and server requests, A2A streaming and push
notifications, UTCP beyond its manual with HTTP templates.

Redact text before it leaves with `vector2.ai.redact.Redaction` (emails, phone numbers and your literal strings).
