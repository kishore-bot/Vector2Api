# 09. Protocols

Sources: the owner's study guides on AI tool connectivity, agent communication protocols, AI security and token management, LangChain and LangGraph, and backend background processing. Each protocol is built only after reading its official specification, and its version is recorded.

## AI and agent protocols

| Protocol | What it is for | Status |
| --- | --- | --- |
| Function calling | A model asks the app to run a typed function | Built (P49) |
| OpenAPI | Describes the HTTP API, so tools and agents can use it | Built (P39) |
| MCP | Model Context Protocol: tools, resources and prompts for AI clients | Built (P27 to P30, P49). More in [08](08-ai-agents-memory.md) |
| JSON-RPC 2.0 | The message format under MCP and A2A, also usable on its own | After Linux (P54) |
| A2A | Agent to agent: one agent gives work to another | After Linux (P54) |
| AG-UI | Agent to user interface: streams agent steps to a front end | After Linux (P54) |
| A2UI | Agent describes interface parts for a client to show | After Linux (P54) |
| OASF | Open agent description format, for directories of agents | After Linux (P54) |
| UTCP | Universal Tool Calling Protocol: tools called directly over their own protocol | After Linux (P54) |
| NLWeb | Natural-language queries over a site's data | After Linux (P54) |
| WebMCP | A website offers its actions to agents in the browser | After Linux |
| Agent Client Protocol | Editors talk to coding agents | After Linux |
| ANP | Agent Network Protocol: agents find and trust each other on the open web | After Linux |
| SLIM | Secure messaging layer for agents | After Linux |

## Commerce and payments

| Protocol | Status |
| --- | --- |
| UCP, ACP (agentic commerce), AP2, x402, MPP | **Need an owner decision** on providers and accounts. Build only if a product sells something |

## Security, observability and data

| Protocol | What it is for | Status |
| --- | --- | --- |
| OAuth 2.1, OIDC, JWT | Login and tokens | Built (P24) |
| AuthZEN | A standard API to ask "may this user do this?" | After Linux (P55) |
| OpenTelemetry (OTLP) | Export Pulse traces and metrics to standard tools | After Linux (P55) |
| CloudEvents | A standard envelope for events between systems | After Linux (P55) |
| AsyncAPI | Describes events and channels, like OpenAPI does for HTTP | After Linux (P55) |
| MQTT 5 | Sensors and devices | After Linux (P56) |
| PostGIS, OGC API | Maps and locations | After Linux (P56) |

## Transports (built)

HTTP/3, HTTP/2, HTTP/1.1, WebSocket, WebTransport, SSE, gRPC, GraphQL: Built (P38 to P42). WebRTC: After Linux.

## Background-work patterns still missing

From the background processing guide. What is built: jobs, workers, schedules, queues, retries with backoff, dead letters, idempotency, leases and heartbeats, the outbox, timeouts, backpressure, graceful shutdown, health checks, cache with TTL (P10, P20, P35 to P37, P46).

| Pattern | Plan | Status |
| --- | --- | --- |
| Saga and workflows | `@flow` with undo steps, see [01](01-principles.md) | After Linux |
| Webhooks out | `@webhook`: signed, retried through jobs | After Linux |
| Webhooks in | Signature check and replay protection, as a typed parameter | After Linux |
| Leader election and distributed locks | `lock("name")` on PostgreSQL advisory locks | After Linux |
| Misfire and catch-up for schedules | `@job(schedule=..., misfire="skip" or "run_once")` | After Linux |
| Overlap policy | `@job(overlap="skip" or "queue")` | After Linux |
| Timezone and DST for schedules | Schedules with an explicit time zone | After Linux |
| Batch and ETL | `@batch` jobs in chunks, restartable | After Linux |
| Message brokers | Kafka, RabbitMQ, NATS, Redis Streams as event relay adapters | After Linux |
| Priority and delayed jobs | Check what P35 covers, add what is missing | Check first |

## Rules

- Read the official specification first and record its version in the phase record.
- Test against an independent client or server, never only our own.
- Each protocol is an add-on ([03](03-core-and-addons.md)). An app that doesn't use it pays nothing.
