# IDEAS: every idea in the notes, mapped

Source: `reference/VECTOR-IDEAS-ORIGINAL.txt` (private, kept only on the owner's PC, never edited). "L" means a line number in that file. Decisions: a phase ([PHASES.md](PHASES.md)), **After Linux** (after P48), or **Dropped** with a reason. The notes use the names VectorAPI and Vector Time. The project name is now Vector2API.

## A. Engine and language choices (L1 to L1140)

| Idea | Decision |
| --- | --- |
| FastAPI rewritten in C++26 (L1) | Changed: Rust engine, C++26 only where it wins. P01, P03 |
| Custom HTTP engine, Asio, Drogon, CMake, GoogleTest (L125 to L220) | Dropped: Rust and Tokio replace them |
| Compiled routing, custom JSON, schema validation, memory pools (L35 to L70) | P03, P04, P06 |
| OOP-first architecture, 5 OOP concepts, layers (L226 to L400) | Dropped: units replace layers. Composition kept |
| Spring-like DI, modules, lifecycle, middleware (L408 to L650) | P07, P08 |
| Hybrid C++/Rust/Python and language roles (L662 to L800, L1689) | P01, [02](02-architecture.md) |
| C ABI between languages, versioned (L961, L1764) | P01, P43, [05](05-engine.md) |
| Security components VectorAuth, Access, Guard, Shield, TLS, Vault, Audit, Sandbox, Policy (L803 to L890) | P24 to P26, P16, P29 |
| Multi-language native extensions: C, C++, Rust (L890 to L960) | P43 |
| Extension modes: trusted, isolated process, WASM sandbox (L991, L1823) | Trusted in P43. Isolated and WASM: **After Linux** |
| Extension marketplace (L1101) | **After Linux** (curated `vector add` first, P38+) |
| Four products vision (L1120) | Reduced to one framework with packages |
| Research of FastAPI and Spring pain points (L1148 to L1511) | [01-vision](01-vision.md). Explainable DI P07. Config provenance P15. Startup plan P07. Lightweight test runtime P34 |
| Python 3.15 and free-threaded support (L2165) | P01, P11 trial |
| Name options VectorAPI, VectorTime, VectorSpace (L8106) | Done: Vector2API. Trademark check before publishing |

## B. Runtime and threads (L1899 to L2210, L3854 to L4010)

| Idea | Decision |
| --- | --- |
| Smart Runtime: scheduler, resource manager, workload classes (L1899 to L2080) | P09, P10 |
| Easy threading `@Thread.parallel/background/cpu` (L2083) | Changed to `@on(cpu)`, `@on(blocking)`, `@job`. P09, P35 |
| `@Thread.auto` automatic mode (L2182) | Dropped: explicit is clearer. Revisit after P32 data |
| Thread manager: limits, priority, cancel, timeout, deadlock diagnostics, backpressure, graceful shutdown (L2131) | P09, P10, [05](05-engine.md) |
| Adaptive runtime reacting to CPU, memory, pool, latency (L2027) | P10 basic limits. Adaptive tuning **After Linux** |
| VectorWorker, Scheduler, Queue, Cache, Event, Balancer (L3854 to L3930) | P35, P36, P37. Balancer: P10 limits only. Distributed scheduler leader: P35 lock |
| Execution Fabric, graph, planner, composer (L4270 to L4470) | Partly: startup plan P07, scope tree P09. Full execution graph **After Linux** |
| Kotlin-style coroutines (owner request) | P04, P09, [06](06-coroutines.md) |

## C. Developer model (L4474 to L5560)

| Idea | Decision |
| --- | --- |
| Modern annotations, not long `@capability` blocks (L4474 to L4620) | P07 short decorators |
| Reusable annotation profiles, named contracts (L4618, L4742) | P08 unit contracts |
| Remove mandatory controller OOP (L4669) | P07 |
| Vector Units, contracts, capabilities, flows, file layout (L4806 to L5000) | P07, P08. `unit.vx` file format: Dropped (plain Python and `vector.toml`) |
| Non-negotiable principles: ownership, explicit dependencies (L5001) | P08 |
| Injection without OOP: `@provide`, `use()`, scopes, lifecycle (L5025 to L5176) | P07 by type annotation. `use()` Dropped |
| Dependency Intelligence: cycles, missing, duplicate, scope, leaks, unused, expensive init (L5176) | P07 (first four), P23 and P32 for leaks and cost |
| Dependency graph in TUI (L5176, L3384) | P33 |
| Shared context `ctx.*` namespaces, immutable shared config, request isolation (L5241 to L5392) | Request isolation and shared config P07. `ctx.*` Dropped |
| Zero-config infrastructure: declare a database and it connects (L5529) | P15 for database. Cache and queue P35, P37 |
| Flows: business workflow orchestration (L6815, L7023) | **After Linux** |
| Vector State, Vector Tenant, Vector Lifecycle, Resilience, Schema (L6872 to L6940) | Lifecycle P03. Tenant P25. Schema P06. Resilience P10 and P35. State: Dropped (no clear need) |
| Native code kept apart from app code (L6837, L6593) | Done in layout: `crates/`, `native/`, `python/` |
| Folders not the architecture (L6854) | P08 enforces by contracts, not folders |

## D. Architecture modes and distributed systems (L3697 to L3850, L6939 to L7134)

| Idea | Decision |
| --- | --- |
| Modular monolith (default), microservices, single app (L3697) | Monolith and single: P08. Microservices **After Linux** |
| Architecture manager `--architecture` flag (L3790) | P13 flag, behavior as above |
| Service discovery, mesh, gateway, versioning (L3431) | **After Linux** |
| Saga, outbox, idempotency, distributed locks, event ordering (L3498, L6939) | Outbox P36. Idempotency P20. Saga, distributed locks, ordering: **After Linux** |
| Backpressure, adaptive concurrency, circuit breakers, bulkheads, retries, load shedding (L3498) | Backpressure, shedding, bulkhead limits, circuit breaker P10. Retries P35 |
| Architecture Intelligence: `vector analyze architecture` (L3557, L7048) | Cycles and unused units in P08 and P33. Full analyze **After Linux** |
| Cloud native: Docker, Kubernetes, probes, scaling (L3580, L6939) | Health and readiness probes P03. Docker and Kubernetes **After Linux** |
| Blue-green, canary, backup, drift detection (L6939) | **After Linux** |
| Zero-trust service communication, mTLS (L3498, L4155) | **After Linux** |
| Priorities P0 to P3 and "do not build everything at once" (L3637, L7134) | Reflected in phase order |
| Vector Contract: types, operations, resources, security, events, ABI, versions (L3637, L7023) | P08, P43, [05 section 9](05-engine.md) |

## E. CLI, debugger, studio (L2208 to L2440, L3281 to L3430)

| Idea | Decision |
| --- | --- |
| CLI: create, dev, debug, inspect, profile, doctor (L2326) | P13, P14, P32, P13 |
| Interactive debugger like IntelliJ and cross-language debugging (L2245 to L2325) | **After Linux**. Profiler P32 gives native stacks first |
| Hot reload across Python and native (L3498) | P14 for Python. Native reload **After Linux** |
| Vector Studio IDE plugins (VS Code, IntelliJ) (L2373) | **After Linux** |
| Terminal dashboard with Ratatui (L3281 to L3430) | P33 |
| Graph commands, monitor commands (L3401) | P33 |
| Desktop Studio (Tauri, React) (L6147 to L6230) | **After Linux** |
| Crash diagnostics, build optimization, extension compatibility check (L2326) | P32 crash reports. Others **After Linux** |
| Migration assistant, code generation, architecture linting (L6939) | P21, P13 generators, P45 |
| Automatic API client generation (L3498) | P39 (OpenAPI), clients **After Linux** |
| Playground and schema visualization (L3498) | **After Linux** |

## F. ORM (L2443 to L3280, L8956 to L9400)

| Idea | Decision |
| --- | --- |
| Rust ORM with Python declarations, SeaORM, Diesel, SQLx (L2443 to L2566) | [08](08-orm.md). Crate chosen in P17 |
| Model, Query, Migration, Relation, Pool, Transaction, Schema, Cache, Replication (L2464) | P18, P17, P20 to P22 |
| Django-like `objects.filter` API (L2505) | Dropped by the owner ("sucks") |
| Query DSL, SQL API, Repository API (L2595 to L2680) | DSL and `db.sql` P18. Repository API: dropped at first, later built as the generic `Repo[T]` (P59) |
| Typed uppercase `SELECT(...)` DSL (L2622) | Dropped |
| Automatic transactions, savepoints, isolation, deadlock retry, timeout, read-only (L2682) | P20 (read-only flag included) |
| Auto SQL safety, identifier check, policies (L2730, L3076 to L3280) | P17, P18, P26 |
| Query optimizer: eager load, index hints, columns, duplicates, joins, batching (L2760) | P22, P23. Automatic join rewriting: Dropped (suggest only) |
| Vector Query Intelligence pipeline (L2800) | P18 planner, P23 analysis |
| Migration engine and commands, checksums, locks, zero-downtime (L2830 to L2900) | P21 |
| ORM error detection (invalid column, type, relation, leak, long query, unsafe migration) (L2903) | P18, P21, P23 |
| Mandatory 1.0 feature table: pooling, async drivers, multi-tenancy, replicas (L2974) | P17, P25, P22 |
| ORM Intelligence suggestions (L3031) | P23, suggest only |
| SQL injection layers, firewall, eight protections, raw SQL modes (L3076 to L3235) | P17, P26 |
| N+1, M+1, duplicate, round trips, scans, excess data, pagination, unbounded, pool exhaustion (L8956) | P22, P23 |
| Concurrency guard: optimistic, pessimistic, row, advisory locks, atomic, constraints, serializable (L9017) | P20 |
| Transaction intelligence: timeout, leak, long-running, outside call (L9096) | P20, P23 |
| Data integrity: FK, unique, check, null, tenant, idempotency (L9133) | P18, P21, P25, P20 |
| ORM Doctor and live ORM view in Pulse (L9158, L9187) | P23, P31 |
| ORM Doctor MCP integration (L9209) | P27 |
| Other databases, replication products (L2974) | **After Linux** |

## G. Security (L4009 to L4270)

| Idea | Decision |
| --- | --- |
| OAuth 2.0, OIDC, JWT, opaque tokens (L4054) | P24 |
| Passkeys, MFA, sessions, token revocation, service auth (L4054) | **After Linux** (needs user store). Revocation list P24 basic |
| RBAC and ABAC, policy engine (L4009) | P25 |
| RFC 9700, OAuth 2.1, DPoP, WebAuthn, TLS 1.3 (L4077) | TLS 1.3 P03. RFC 9700 checks P24. DPoP, WebAuthn **After Linux** |
| Post-quantum FIPS 203, 204, 205 (L4077) | **After Linux** |
| Crypto: hashing, signing, rotation, key derivation, hardware keys (L4130) | Audited libraries only. Rotation P16. Hardware keys **After Linux** |
| Security at every layer table (L4155) | Spread over P25, P26, P28 |
| Security Scanner list (L4198) | P26 |
| Secrets rotation, supply-chain security, SBOM, security policy audit (L3498) | P16, P45 |
| Rate limiting and abuse protection (VectorShield) (L803) | P10 (basic), P25 (per tenant) |

## H. Config, environments, secrets (L5392 to L5790)

| Idea | Decision |
| --- | --- |
| No mandatory `.env`, typed config, `vector.toml` (L5392 to L5660) | P15 |
| Config intelligence: validation, secret detection, graph, hot reload, diff, dependency analysis (L5478) | P15 (all except hot reload of non-trivial settings: P14) |
| Flavors dev, uat, release, switch commands (L5566, L5659) | P15 |
| Secret Vault, `vector secrets` (L5674 to L5730) | P16. Cloud KMS **After Linux** |
| Environment intelligence: dangerous combinations, no shared dev DB (L5730) | P15 |
| Config guard and graph (L5760) | P15, P33 |

## I. Observability (L5796 to L6230)

| Idea | Decision |
| --- | --- |
| Execution records instead of logs, five primitives (L5796 to L5860) | P31 |
| Profiler: CPU, memory, concurrency, I/O (L5862) | P32 |
| Automatic instrumentation and `ctx.pulse.mark` (L5915) | P31 |
| Pulse architecture, sensitive filter, buffer, trace, metrics (L5950, L6013) | P31 |
| Live view, execution explorer, performance studio, flame graphs (L5965 to L6010) | P33 (terminal). Desktop **After Linux** |
| Pulse protocol, OpenTelemetry, local store (L6038) | P31 for local tracing and storage. OpenTelemetry export in P55 after Linux |
| Anomaly indicators (L5965) | P33 basic. Smart anomaly **After Linux** |
| Deadlock detection and runtime health analysis (L6939) | P32 |

## J. Testing (L6230 to L6340)

| Idea | Decision |
| --- | --- |
| Test Fabric: scenarios, unit, integration, contract, DB, API, security, load, stress, property, fuzz, regression (L6230) | P34, [11](11-pulse-testing.md) |
| Automatic test environment with isolated resources (L6290) | P34 |
| Test Intelligence: suggested tests from graph (L6320) | **After Linux** |
| `vector test` flags (L6622) | P34 |
| Test generation (L3498) | **After Linux** |

## K. AI platform (L6340 to L6490)

| Idea | Decision |
| --- | --- |
| AI Fabric: gateway, provider choice, agents, tools, RAG, memory, embeddings, knowledge, evals (L6340) | Owner decision, 22 December 2026. P49 includes the model gateway, token and spend controls, LangChain, LangGraph, tool approvals and MCP. P50 covers RAG. Evals and long-term memory follow P56 |
| AI observability, AI security, AI testing (L6420 to L6486) | **After Linux** |
| Native inference workers (L2000) | **After Linux** |

## L. Communication and API tools (L7162 to L7590)

| Idea | Decision |
| --- | --- |
| Communication Fabric: REST, streaming, SSE, WebSocket, gRPC, events (L7162 to L7215) | P38, P40, P36 |
| One operation, many transports (L7215) | P38 to P42, [07](07-transport.md) |
| Interface Studio: API, WebSocket, event, gRPC explorers (L7267) | **After Linux** |
| OpenAPI, AsyncAPI, CloudEvents, Protobuf, RFC 6455 (L7308) | OpenAPI P39. Protobuf P40. AsyncAPI and CloudEvents P55 after Linux |
| Protocol bound to execution: WebSocket to ORM to event to worker (L7355) | P36, P38 |
| Do not make protocols the architecture (L7397) | Rule in [07](07-transport.md) |
| Vector Connect: Postman, Bruno, Insomnia, free and offline rules (L7435 to L7590) | P39 (Postman, Bruno). Insomnia **After Linux** |
| GraphQL, API versioning, compatibility checking, client SDKs (L6939) | GraphQL P42. Compatibility check P45. Versioning and SDKs **After Linux** |
| Rooms, channels, presence (L7179) | P38 basic rooms. Presence **After Linux** |

## M. DevFlow (L7589 to L7860)

| Idea | Decision |
| --- | --- |
| Git intelligence, PR intelligence, quality gates, collaboration, release, deployment (L7589 to L7770) | **After Linux**. Integrate with Git hosts, never replace |
| `vector task start` workflow (L7634) | **After Linux** |
| Change Impact Intelligence (L7769) | **After Linux** |
| Vector Release, Deploy, Pipeline, Review, Change, Git (L7788) | **After Linux**. Release check is P45 |

## N. Agents, MCP, Guard (L7855 to L8955)

| Idea | Decision |
| --- | --- |
| Modular engine, `vector add` (L7855) | P13, P38 |
| Release Guard `vector release check` (L7893) | P45 |
| Vector MCP: resources, tools, prompts, five categories, three permission levels (L7954) | P27, P28 |
| STDIO and Streamable HTTP, Claude Code, Codex, Copilot (L8040) | Stdio in P27. Streamable HTTP and OAuth-backed remote app tools in P49 |
| Project Intelligence for agents (L8079) | P27 |
| Connect external MCP servers (GitHub, DB, files, docs, cloud) (L8194) | P49 adds an allowlisted MCP client. Individual services require their own authorization |
| `vector agent setup` and `vector mcp add` (L8225) | P30 (`agent setup`). `mcp add` **After Linux** |
| Vector Guard: stages, mandatory denials, report, protected constitution (L8290 to L8470) | P29 |
| Agent Activity Monitor (L8471) | P29 |
| What agents may access, redaction (L8600) | P28 |
| Vector Optimize: performance agent loop (L8669) | **After Linux** |
| Vector RedTeam, multi-agent hub, remediation (L8760 to L8955) | **After Linux** |
| Isolated agent execution (L8563) | P28 basic. Full sandbox **After Linux** |

## O. Business and community (L9230 to L9593)

| Idea | Decision |
| --- | --- |
| Market signals, assessment, what to launch with (L9230 to L9330) | Dropped from engineering docs. Opinion, not requirement |
| Popularity milestones (L9330) | Dropped (not engineering) |
| Sharing the idea for money, grants, pitch deck, protect the idea (L9380 to L9550) | Dropped from docs. Owner's own business choice. Note: do not publish private details early |
| Open source, free to use, community driven (L9483) | [12](12-packages-release.md): rule kept |
| Licence choice Apache 2.0, MIT, AGPL (L9550) | Open. Decide before public release |
| Business notes (L9528) | Dropped from docs (not engineering) |
| Tagline "AI-native backend engine", logo direction (L9209) | Dropped. Marketing, not design. Owner may revisit |

## Uncertain mappings

- "Flows" (workflow orchestration), "Vector State": no clear owner need, parked.
- Notes lines near L9230 to L9400 (market advice) were skimmed, not read in full.

## Protocol schedule after Linux

Owner decision, 22 December 2026. P54 through P56 follow Linux sign-off
in P48. Check the official specifications before implementation.

| Phase | Planned scope |
| --- | --- |
| P54 | JSON-RPC 2.0, A2A, AG-UI, A2UI, OASF, UTCP and NLWeb |
| P55 | AuthZEN, OpenTelemetry, CloudEvents and AsyncAPI |
| P56 | MQTT 5, PostGIS and OGC API Features |
| Later | WebRTC, WebMCP, editor Agent Client Protocol, ANP and SLIM review, UCP, Agentic Commerce Protocol, AP2, x402 and MPP, sandboxed generated code, AI evaluations and long-term agent memory |

Payment protocols need decisions on providers, accounts and legal
checks. Generated code isolation includes separate processes and WASM.
