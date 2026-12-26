# PHASES: the only status tracker

Status values: ACTIVE (work now), PENDING, BLOCKED, DONE (needs a record with passing evidence).
Follow the row order. P41 comes before P40 because gRPC uses HTTP/2.
P49 and P50 come before P44. P51 through P53 come after P48.
Commands marked *(planned)* do not exist yet and may change when the phase is designed. All commands run in WSL Arch Linux.

**Next action:** Windows part 2 (`vector2-server` for Windows, several workers, signing). See [Publishing](../dev/publishing.md).

P86 to P89 are reviewed and merged into `dev`.

## Stage 0: Reset

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P00 | DONE | Clean repo, tag `vector1-final`, new docs ([record](records/P00.md)) | `git show vector1-final:README.md` works, notes checksum matches, all doc links resolve |

## Stage 1: Speed proof

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P01 | DONE | PyO3 extension on Python 3.15 that calls one C23 and one C++26 function ([record](records/P01.md)) | `cargo test -p v2-native && uv run pytest tests/test_native.py`: results correct from all three languages |
| P02 | DONE | HTTP/3 benchmark: Go (`quic-go`), FastAPI (Hypercorn), bare Rust on `tokio-quiche` and on `quinn` + `h3`. `quinn` chosen ([record](records/P02.md)) | `"../Vector Test/Test 3/run.sh" check`: all peers pass 20 checks, planted wrong answers are caught. Record picks the QUIC library from data |
| P03 | DONE | Engine: QUIC, HTTP/3, router, native lane, overload limits, clean shutdown ([record](records/P03.md)) | `curl --http3-only` exact bytes. Bad-input, overload and UDP-relay (drop, reorder, block) tests pass. Blocked UDP fails clearly |
| P04 | DONE | `@unit`, `@query`, injection, validation, async driver, `scope()` with deadlines, Rust JSON ([record](records/P04.md)) | `pytest tests`: same endpoint as a Python method. Disconnect, errors, 1,000 mixed-tenant requests, asyncio library all pass |
| P05 | DONE | Full comparison and report ([record](records/P05.md)) | `"../Vector Test/Test 3/run.sh" gate`: both lanes pass the gate in [03-performance.md](03-performance.md), except native at 8 clients, which is not decided |

## Stage 2: Core

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P06 | DONE | Schemas: types to compiled validators, Rust JSON, error shape ([record](records/P06.md)) | `cargo test -p v2-core && uv run pytest tests/test_schema.py`: bodies, types and errors in both directions |
| P07 | DONE | Units, injection by type, startup plan, `vector explain` ([record](records/P07.md)) | `pytest tests/test_units.py tests/test_explain.py`: missing and duplicate providers fail at startup |
| P08 | DONE | Module boundaries: unit contracts, cycle detection with path ([record](records/P08.md)) | `pytest tests/test_boundaries.py`: another unit sees only the contract |
| P09 | DONE | Coroutines: `scope`, supervisor, deadlines, dispatchers, `Flow`, `channel`, `seq`, `@stream` ([record](records/P09.md)) | `pytest tests/test_scope.py tests/test_flow.py tests/test_pools.py tests/test_stream.py` |
| P10 | DONE | Overload control: admission, per-unit and per-tenant limits, load shedding, circuit breakers for outside calls ([record](records/P10.md)) | `cargo test -p v2-core limits`, `cargo test -p v2-transport overload`, `pytest tests/test_limits.py` |
| P11 | DONE | Multicore: process per core, QUIC connection-ID routing, free-threaded 3.15t trial ([record](records/P11.md)) | `cargo test -p v2-transport --test group`, `pytest tests/test_workers.py`, `"../Vector Test/Test 3/run.sh" scale` |
| P12 | DONE | Vector Wire trial: 31% less CPU than HTTP/3 with 64 clients, 22% with one. Kept as a design for the microservice mode after Linux ([record](records/P12.md)) | `"../Vector Test/Test 3/wire.sh"`: decision recorded |

## Stage 3: CLI and config

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P13 | DONE | `vector new` (with `.venv` and docs of the app), `vector g unit`, `vector docs`, `vector call`, `vector check`, `vector doctor` ([record](records/P13.md)) | `pytest tests/test_new.py tests/test_docs.py tests/test_check.py tests/test_doctor.py tests/test_call.py`: a new project works alone, without network |
| P14 | DONE | `vector dev` with a local TLS certificate and hot reload ([record](records/P14.md)) | `pytest tests/test_dev.py`: an edit is served by the next call, broken code keeps the old version |
| P15 | DONE | Typed settings from `vector.toml`, flavors dev, uat and release, `vector run`, `vector config` ([record](records/P15.md)) | `pytest tests/test_config.py`: every mistake names its place |
| P16 | DONE | Encrypted secrets, typed as `Secret`, hidden in logs and tracebacks, `vector secrets` ([record](records/P16.md)) | `pytest tests/test_vault.py`: no secret in logs, answers or tracebacks |

## Stage 4: Automatic ORM

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P17 | DONE | PostgreSQL driver, pool, parameter binding | `cargo test -p v2-db` against a local PostgreSQL: [P17](records/P17.md) |
| P18 | DONE | `Model` classes: tables, relations, constraints, queries | `pytest tests/test_models.py`: [P18](records/P18.md) |
| P19 | DONE | Native query lane with PostgreSQL, compared with Go ([record](records/P19.md)) | `"../Vector Test/Test 3/run.sh" gate-db`: 120 to 221% of Go, p99 lower, 0 wrong answers |
| P20 | DONE | Transactions, savepoints, locking, version check, atomic ops, idempotency keys ([record](records/P20.md)) | `pytest tests/test_tx.py`: lost updates, deadlock retry, locks, savepoints, idempotency keys, 33 Python and 12 Rust planted bugs caught |
| P21 | DONE | Automatic migrations, review, baseline, apply, rollback and drift ([record](records/P21.md)) | `pytest tests/test_migr*.py`: 13 passed, 12 planted faults caught |
| P22 | DONE | N+1 batching, query cache, opt-in replica routing ([record](records/P22.md)) | `pytest tests/test_batch.py tests/test_cache.py tests/test_replica.py`: 1 or 2 statements, real standby, 80/80 planted faults caught |
| P23 | DONE | `vector db doctor`, `analyze`, `explain`, pool and leak monitoring ([record](records/P23.md)) | `pytest tests/test_db_doctor.py tests/test_analyze.py`, Rust pool tests and 34/34 planted faults caught |

## Stage 5: Security

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P24 | DONE | OIDC provider and JWT token checks | [Record](records/P24.md), 37 auth tests including provider compatibility, 15 planted faults caught |
| P25 | DONE | Permissions and tenant isolation | [Record](records/P25.md), 1000 concurrent mixed requests and 13 planted faults caught |
| P26 | DONE | SQL guard (firewall, admin-only raw mode) and security scanner | [Record](records/P26.md), 123 refusals, 40 normal queries and 14 planted faults caught |

## Stage 6: AI agents

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P27 | DONE | Local MCP server, project map, explanations, static checks, opt-in tests and dev database doctor | [Record](records/P27.md), official MCP client and 33 focused tests |
| P28 | DONE | Agent permissions: read, execute, write levels, secret redaction | [Record](records/P28.md), 171 focused tests and 7 planted defects caught |
| P29 | DONE | Guard pre-action, live and task checks, protected rules and activity | [Record](records/P29.md), 103 Guard tests and 8 planted defects caught |
| P30 | DONE | `vector agent setup` for Claude Code, Codex, Copilot | [Record](records/P30.md), 54 setup tests, 3 SDK launches and 7 planted defects caught |

## Stage 7: Pulse and tests

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P31 | DONE | Execution records and traces, sensitive data filter | [Record](records/P31.md), 18 Pulse tests and HTTP/3 CPU measurements |
| P32 | DONE | Profiler: CPU, memory, concurrency, I/O | [Record](records/P32.md), known slow HTTP/3 handler in all four modes |
| P33 | DONE | Terminal dashboard (`vector dashboard`) and graph commands | [Record](records/P33.md), snapshots, terminal refresh and live HTTP/3 and pool metrics |
| P34 | DONE | Test runner, HTTP/3 scenarios, isolated PostgreSQL and native server cleanup | [Record](records/P34.md), orders scenario, 17 focused tests and strict suite |

## Stage 8: Background

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P35 | DONE | `@job`, PostgreSQL leases, schedules, retries and dead letters | [Record](records/P35.md), worker recovery, 1,000 jobs, DST, 12 planted faults and strict checks |
| P36 | DONE | Typed events, transactional outbox, local live streams and broker relay | [Record](records/P36.md), PostgreSQL rollback and recovery, 3,000 effects, 10 planted faults and strict checks |
| P37 | DONE | Worker-local method and ORM cache with stampede protection | [Record](records/P37.md), 1,000 concurrent callers, two PostgreSQL-backed workers, 11 planted faults and strict checks |

## Stage 9: Packages

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P38 | DONE | WebTransport, WebSocket, SSE and worker-local tenant rooms | [Record](records/P38.md), independent clients, 10,000 ordered items, 11 mutations |
| P39 | DONE | OpenAPI, Postman and Bruno export | [Record](records/P39.md), offline validation, both collection CLIs and 11 mutations |
| P41 | DONE | HTTP/2 and HTTP/1.1 | [Record](records/P41.md), curl passes 20/20 on each HTTP version, 10 planted faults |
| P40 | DONE | gRPC over TLS HTTP/2 | [Record](records/P40.md), grpcurl and SDK, deadline and cancellation, 14 mutations |
| P42 | DONE | GraphQL on TLS with compiled query and command fields | [Record](records/P42.md), independent client, PostgreSQL isolation and batching, 11 mutations |
| P43 | DONE | C23, C++26 and Rust SDK for trusted extensions | [Record](records/P43.md), three loaded libraries, sanitizers and 11 mutations |
| P49 | DONE | AI model gateway, PostgreSQL usage ledger and quotas, LangChain and LangGraph adapters, tool approvals, and MCP server and client | [Record](records/P49.md), real PostgreSQL, fake providers, independent SDK for stdio and HTTP, 31 expanded mutations |
| P50 | DONE | Tenant-scoped `pgvector` retrieval with source metadata, citations, versioned ingestion and bounded context | [Record](records/P50.md), reviewed v1 upgrade, two tenants, protected tool use, 100,000 chunks and 11 expanded mutations |

## Stage 10: Linux complete

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P44 | DONE | Audited CPython 3.15 Linux wheels and SDK headers | [Record](records/P44.md), matching clean builds, HTTP/3 from a clean install and 12 mutations |
| P45 | DONE | `vector release check` and deterministic CycloneDX SBOM | [Record](records/P45.md), nine checked areas, validated SBOM and 14 mutations |
| P46 | DONE | One-hour soak | [Record](records/P46.md), 98,610,646 verified responses, zero errors and full resource drain |
| P47 | BLOCKED | Full Go comparison on real Linux (30 s warmup, 120 s runs) | WSL gate, 22 December 2026 (5 s warmup, 20 s runs): native beats Go HTTP/3 at 1 and 64 clients, but its 8-client trials were all invalid (client-bound). Python and the database lanes use 140 to 230 percent of Go peak RSS (rule: at most 125). Python with PostgreSQL reaches only 79 to 81 percent of Go at 1 and 8 clients. WSL gates of 23 December 2026, before and after the security and memory work: the same picture; lazy imports cut about 3 MB of peak RSS; the standalone `vector2-server` meets both halves on the database bench outside the harness. [Record](records/P47.md) |
| P48 | PENDING | Linux completion sign-off | All records present, owner approves |

## After Linux

Owner decision, 22 December 2026. Build P51 through P56 after P48.
Verify each protocol's official specification and record the version
before implementation.

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P51 | ACTIVE | File sharing and transfers over HTTPS and WebDAV, with SFTP and SMB interoperability | Upload, list, download and resume with independent clients. Verify access, quotas and share boundaries. [Record](records/P51.md): 67 passed; tus (curl, tuspy) and rclone met, quotas and share links not yet. Owner decision, 23 December 2026: modern tech only, so SFTP and SMB are optional legacy add-ons (like FTP in P53) and their live proof is dropped. The litmus WebDAV suite is dropped too; rclone checks WebDAV |
| P52 | ACTIVE | SMTP submission and relay integration, plus inbound mail through a configured gateway | Deliver through a test relay, receive through the gateway, verify TLS and authentication, and retry temporary failures. [Record](records/P52.md): 34 passed, fake SMTP only; no real relay yet |
| P53 | OPTIONAL | FTP and FTPS interoperability for existing file workflows | List, upload, download and resume with independent clients. Verify protected data connections, path confinement and explicit FTP opt-in. [Record](records/P53.md): 18 passed, 1 skipped; client-side checks only. Owner decision, 22 December 2026: legacy, not required for release; the client stays an optional add-on and the live FTPS proof is dropped |
| P54 | ACTIVE | JSON-RPC 2.0 and bounded batch requests, A2A client and server, AG-UI over SSE and WebSocket, validated A2UI descriptions, OASF, UTCP and NLWeb | Independent A2A and AG-UI clients, protocol checks, remote allowlists and shared operation policy. [Record](records/P54.md): 81 passed, in-process only; UTCP route not wired |
| P55 | ACTIVE | AuthZEN policy decisions, OpenTelemetry OTLP export, CloudEvents envelopes and AsyncAPI export | Collector or official receiver proof, independent format validators and fail-closed decision checks. [Record](records/P55.md): 51 passed; no collector or validator run, no protobuf OTLP |
| P56 | ACTIVE | MQTT 5 over TLS, typed PostGIS support and tenant-scoped OGC API Features | 10,000 durable messages, worker recovery, tenant isolation and independent OGC client. [Record](records/P56.md): 65 passed, 5 skipped (no broker, no PostGIS); OGC routes not wired |

Dropped, owner decision 22 December 2026 (backend only): WebRTC, WebMCP,
editor Agent Client Protocol and ANP. Agent payments became P69 and code
signing P70. Isolated execution, evals and agent memory are in P64.

## New design

Owner decision, 22 December 2026: build the design in `docs/project/design/` (was `.new-vector-md/`).
WSL evidence is accepted for P48; a real Linux run is still needed
before any public speed claim. Wave 1 is P57 to P60. Agents write code
while the P47 gate runs; builds and tests run after it, one branch at a time.

| ID | Status | Build | Proof |
| --- | --- | --- | --- |
| P57 | ACTIVE | Web basics: CORS, uploads, sessions, compression, outbound HTTP client, metrics endpoint, Docker image | Tests for each part, independent HTTP/3 client. [Record](records/P57.md): 202 passed; no independent HTTP/3 client, no Docker image built |
| P58 | ACTIVE | Fundamentals: `@before`/`@after` middleware, `@on_start`/`@on_stop` hooks, named rule sets, `vector explain` for one operation, `mcp=False` | Order, error and cancel tests, explain output checks. [Record](records/P58.md): proof met, 41 passed; DONE waits for P48 |
| P59 | ACTIVE | `Repo[T]` generic repository and `Storage` with the local provider and tenant prefixes | Real PostgreSQL, tenant isolation, path confinement, signed URL checks. [Record](records/P59.md): proof met, 41 passed; DONE waits for P48 |
| P60 | ACTIVE | Config: release rules per flavor, key rotation, `vector config explain` and `vector config check` | Release refuses unsafe settings, rotation keeps old secrets readable. [Record](records/P60.md): proof met, 66 passed; DONE waits for P48 |
| P61 | ACTIVE | S3, GCS and Azure storage providers | Test servers such as MinIO and emulators. [Record](records/P61.md): 26 passed, 6 skipped; no live provider ran |
| P62 | ACTIVE | Project shapes and add-ons: `--shape`, `vector add`, `vector remove`, `vector split` | Proposed: a generated app of each shape builds and passes its tests; add then remove leaves no change; split keeps the unit contract. [Record](records/P62.md): 42 passed |
| P63 | ACTIVE | Background work: flows (sagas), outgoing webhooks, locks, schedule policies, batch, brokers | Proposed: a saga rolls back on failure, webhooks retry and stay signed, one lock holder, each broker on a real server. [Record](records/P63.md): 69 passed, 4 skipped (no brokers) |
| P64 | ACTIVE | AI: agent memory, MCP improvements, `@agent`, evals, sandbox | Proposed: memory is tenant-scoped on real PostgreSQL, a real model call through the gateway, the sandbox blocks network and files. [Record](records/P64.md): 63 passed; sandbox not isolated |
| P65 | ACTIVE | SQLite, MySQL and MongoDB | Proposed: the same Repo tests pass on SQLite, MySQL and MongoDB servers. [Record](records/P65.md): 35 passed, 3 skipped (no MySQL, no MongoDB) |
| P66 | ACTIVE | Move measured hot paths to Rust. Owner decision, 22 December 2026: the major paths run on Rust with no Python. First step: `vector build --native` exports the declared parts of an app and a standalone `vector2-server` binary (no CPython in the process) serves them | Same answers as the Python-hosted lane on real PostgreSQL; peak RSS within the P47 rule. Measured: native-db lane is 38–47 MB because the process hosts CPython, so answering in Rust inside Python saves CPU but not memory. [Measurements](records/P66.md): standalone `vector2-server` 6.5–16.5 MB and 1.18–1.76x go-db throughput, not yet in the harness |
| P67 | ACTIVE | Developer features: API versioning, accounts, flags, i18n, audit | Proposed: version routing, accounts and flags on real PostgreSQL, i18n fallbacks, audit rows not lost under conflict. [Record](records/P67.md): 120 passed |
| P68 | ACTIVE | VS Code extension and Vector Studio | Proposed: extension builds, 60 unit tests pass, Studio views load against a running app |
| P69 | ACTIVE | Optional `payments` add-on: x402 (HTTP 402) and AP2 mandates behind one provider-neutral API, price per operation | Fake facilitator tests: 402 answer, verify, settle, replay refused, nothing served before payment. Real providers, accounts and legal checks need the owner. Decision, 23 December 2026: no refund step for x402 or AP2, because a failed settle moves no money; the result stays withheld (402). A settle timeout or error may have moved money: the result is withheld with 503 and the claim is `settle_unknown`, for the owner to check. Card providers such as Stripe are not built |
| P70 | ACTIVE | Release signing: Authenticode for the Windows engine file and build attestations for every wheel | Signing runs when the owner adds a certificate or signing service, and is skipped cleanly without one; attestations verify with `gh attestation verify` |
| P71 | DONE | Isolated Vector2API performance experiments | 300 valid pairs. The final Rust queue and PGO build saved 15.12%, 11.93%, and 4.67% CPU at 1, 8, and 64 clients. The eight-worker forkserver with freezing met the prototype memory gate. App GC defaults stay in place. [Record](records/P71.md) |
| P72 | DONE | Standalone x86-64-v3 PGO and Linux BOLT trials | 45 valid pairs. Generic PGO saved 17.61%, 18.06%, and 16.09% CPU at 1, 8, and 64 clients. v3 and BOLT missed the CPU gate, and BOLT also exceeded the peak RSS guardrail. [Record](records/P72.md) |
| P73 | DONE | Generic PGO for the Linux x86_64 `vector2-server` wheel | 15 of 15 paired Test 3 trials saved at least 3% CPU. Median savings were 19.13%, 19.05%, and 17.62% at 1, 8, and 64 clients, with every guardrail met. The optimized manylinux wheel passed clean-venv smoke tests. [Record](records/P73.md) |
| P74 | DONE | One ORM on PostgreSQL, SQLite, MySQL, MongoDB and Neo4j | The same `Model`, `Repo[T]` and query code passes one shared test suite on all five databases, on real servers. Every remaining difference is listed in the docs. [Record](records/P74.md) |
| P75 | DONE | `@rag`, `@cag` and one AI gateway | An app answers from its own documents with one decorator, and every model call goes through quota, price and limits. Fake providers only. [Record](records/P75.md) |
| P76 | DONE | Connections to outside AI services | Declared MCP, A2A and UTCP tools work against servers made with the official SDKs. [Record](records/P76.md) |
| P77 | DONE | Answers are classes | A route that returns `dict`, `Any` or no type stops the app at startup. [Record](records/P77.md) |
| P78 | DONE | Agent routes, approvals, audit log, usage report, redaction, long chats | A person approves a risky call, it runs once, and the audit log shows it. Cost is reported by day, user and feature. [Record](records/P78.md) |
| P79 | DONE | Automatic dependency injection | `App(Orders)` works with `@provider` alone, also with `yield`, names, interfaces, lists and flavors. [Record](records/P79.md) |
| P80 | DONE | Coroutines and Flow: `StateFlow`, `SharedFlow`, Flow operators | A Rust fan-out for `@stream` encodes each item once. 1,000 HTTP/3 listeners got every item. A stop now waits for HTTP/1.1 and HTTP/2 requests too. [Record](records/P80.md) |
| P81 | DONE | Test classes with injection | `@app_test` and `@unit_test` fill `api` and `Fake[T]` fields by type. A new app and new fakes for each test, also after a failure or a cancel. [Record](records/P81.md) |
| P84 | DONE | Framework gaps: search without case, `set_many`, clearer errors, TCP limits | `icontains` and `istarts_with` on every database. `set_many` moves many rows in one transaction, all or none. Clearer errors for `Caller.tenant` and raw UPDATE SET. `tcp_connections` and `tcp_connections_per_address`. [Record](records/P84.md) |
| P82 | DONE | Windows, part 1 | `vector dev`, `run`, `test`, `call`, `check` and `doctor` run on real Windows; the rest says that it needs Linux. [Record](records/P82.md) |
| P83 | DONE | Framework gaps, input | `+` in a query is a space. A body field may be a union of plain types, refused at startup when JSON cannot tell its members apart. The idempotency digest uses canonical JSON, old keys still match. `MaxLen` counts characters; a text without `MaxLen` holds 4,096. Points 4, 7, 8 and 9 are in another branch. [Record](records/P83.md) |
| P85 | DONE | Fixes after the first comparison with Go and FastAPI | The first answer on a new HTTPS connection takes 0.2 ms, not 42. `workers` above 1 also serves HTTP/1.1 and HTTP/2. [Record](records/P85.md) |
| P86 | DONE | Developer APIs and runtime controls | All eight [Next ideas](NEXT-IDEAS.md) steps verified. Five databases, 142 Test 4 checks, 258 Rust tests and the Python suite including the Podman image rerun. [Record](records/P86.md) |
| P87 | DONE | A row with its children in one query, typed `db.sql` | `db.load` and `query(Model).get(View)`: one SELECT on PostgreSQL, read by Rust. `db.sql` needs a class (breaking). `icontains` works on MongoDB. A build with symbols. P86 later made it one statement on all five databases. [Record](records/P87.md) |
| P88 | DONE | HTTP transport measurements and research decisions | Keep 128 KiB of HTTP/2 receive credit per stream. The lossy 1 MiB upload improved from 2.87 to 5.27 MiB/s on one connection, and 100 MiB uploads finished within the existing deadline. [Record](records/P88.md) |
| P89 | DONE | Faster TLS handshake | One round trip instead of two, with the post-quantum key exchange X25519MLKEM768: 0.6 to 0.7 ms instead of 2.8. [Record](records/P89.md) |
| P90 | DONE | Fewer trips to the database | Checked insert, first read with BEGIN, `db.counts`, filters with `Given`. Create with 32 clients 912 to 1,527/s with the app unchanged. With Go's lock we stay behind Go in create, change and mixed. [Record](records/P90.md) |
| P91 | DONE | The release build taken apart | One signal to Python for each turn of the network thread: `/health` on one CPU with 32 clients went from 17,037 to 66,480 requests a second, with one client no change and on two CPUs no loss. With a database the list gains 6 %, the rest nothing. A scheduling policy was tried and removed: up to 17 times slower next to a busy program. [Record](records/P91.md) |
| P92 | DONE | One text per query, rows together, limits under attack | The SQL text is kept for each shape: statistics gain 8 %. `db.counts_of`, `db.add_all`. Fixed: HTTP/3 bodies with empty parts, a pool that cancelled requests could keep empty, HTTP/2 clients that start fast. Compared with Go, FastAPI and Spring Boot: first for reads of one task and lists, second for statistics, slower for writes with equal locks. [Record](records/P92.md) |
| P93 | DONE | Roles and rules as classes, and roles that admins add | `Role`, `Can`, `@rule` and `Access` in one provider. Roles are checked in Rust, `only` filters hold on all five databases, `StoredRoles` keeps roles and members per tenant. 21 planted bugs caught. [Record](records/P93.md) |
| P94 | DONE | Small core: an app loads only what it uses | A small app loads 48 modules of the framework, not 91. `vector check` warns about circular imports, features that reach into each other, unused or undeclared packages and unused add-ons. [Record](records/P94.md) |
| P95 | DONE | CSV, incoming webhooks, personal data, SMS and push | Four add-ons that load only when used: typed CSV in and out, signed webhooks that are handled once, export and erasing of a person's data, Twilio and Firebase. [Record](records/P95.md) |
| P96 | DONE | Coding agents know the code | New MCP tools: what exists, who uses it, why it is so, and a check with file, line and fix. The operator can limit the files of a task. Proposed tests run in a sandbox. [Record](records/P96.md) |
| P97 | DONE | Ready-made login | `vector2.login`: accounts, tokens, cookies, API keys, two-step login, passkeys and password reset on all five databases. 143 live login tests, 0 skipped. [Record](records/P97.md) |
| P98 | DONE | Sums, pages, save_by, text search and encrypted fields | `db.group`, `db.page`, `db.save_by`, `Searchable()` and `Encrypted()` on all five databases, with the tenant and the `only` rules kept. 16 planted bugs caught. [Record](records/P98.md) |
| P99 | DONE | Field rules, health, static files, ETag, security headers, proxies | `Email`, `Url`, `Pattern`, `HealthRoutes`, `Static`, `etag=True`, `[proxy]` with `ClientAddress`. Security headers on every answer. 35 planted bugs caught. [Record](records/P99.md) |
| P100 | ACTIVE | Version 1.0.0 | One page with every feature and tested samples, stricter defaults, a faster Linux wheel, a one-hour soak and a comparison with Go, FastAPI and Spring Boot. [Record](records/P100.md) |
