# 12 Packages and release

Phases cover background work (P35 to P37), Linux packages (P38 to P43
and P49 to P50), Linux completion (P44 to P48), and later integrations
(P51 to P53).

## Modular install

Core is small: transport, router, units, injection, config, basic security, test base, MCP. Everything else is an add-on added with `vector add NAME`.

| Package | What | Phase |
| --- | --- | --- |
| `jobs` | `@job`, schedules, retries, dead letters | P35 |
| `events` | Event bus, transactional outbox | P36 |
| `cache` | Local cache, TTL, eviction, stampede protection. Redis later | P37 |
| `websocket`, `webtransport` | Real-time, rooms, channels | P38 |
| `openapi` | OpenAPI file. Postman and Bruno export | P39 |
| `grpc` | gRPC service from contracts | P40 |
| `http2` (HTTP/2 and HTTP/1.1) | Legacy protocols | P41 |
| `graphql` | GraphQL | P42 |
| `sdk` | C23 header, C++26 and Rust extension SDK | P43 |
| `agents` | LangChain, LangGraph, the model gateway and MCP integration | P49 |
| `orm-postgres` | Part of core ORM, see [08](08-orm.md) | P17+ |

`vector add` installs only curated, version-checked packages with a checksum.

## Jobs, events, cache details

| Item | Plan |
| --- | --- |
| Jobs | Bounded workers, priority, retry with backoff, dead letter queue, persistent storage in PostgreSQL, at-least-once with idempotency key (P35) |
| Schedules | Cron-like, delayed, recurring. One leader per schedule using an advisory lock (P35) |
| Events | In-process pub/sub, durable outbox written in the same transaction, relay to a broker (P36) |
| Cache | TTL, eviction, invalidation by tag, stampede lock, tenant in key (P37) |

## API tool integration (P39)

Generate OpenAPI plus Postman and Bruno files. Rules from the notes: no account needed, no cloud, works offline, files are editable and can be committed. Insomnia is optional later.

## Linux packaging (P44)

Build CPython 3.15 wheels for x86-64 Linux with Maturin. The
`manylinux_2_39_x86_64` wheel targets glibc 2.39 or later and includes
`native/include/vector2.h` and `native/include/vector2.hpp`. Require the
manylinux audit and verify the archive before installing it in a clean
virtual environment. See [P44](records/P44.md) for the commands and
observed toolchain versions. Other architectures follow Linux sign-off.

## Strict release check (P45)

`vector release check` fails if any of these fail.

| Area | Check |
| --- | --- |
| Architecture | Unit boundaries, no cycles |
| Quality | Format, lint, types |
| Security | Scanner, secrets, config for release |
| Dependencies | Lockfile, versions, licenses |
| Database | Migration validation, no unapproved destructive step |
| API | Contract compatibility with the previous release |
| Tests | Required suites pass, coverage threshold |
| Native | Compiler warnings as errors, unsafe policy, sanitizer run |
| Package | Reproducible build, checksum |

The gate uses local lockfiles, caches, and the tools installed in the
release environment. Supply the previous Vector OpenAPI export, a
coverage floor, native sources and two independently built audited
Linux wheels. Run the independent wheel builds at the same canonical
target path so the vendored C source paths stay stable. The gate emits
one deterministic CycloneDX 1.6 SBOM after all checks pass. See the
[developer command](04-developer-api.md#local-release-gate-p45) and
[P45 proof](records/P45.md).

## Soak and Go comparison (P46, P47)

- P46: one hour at fixed load. No memory growth, no error growth, no leaked tasks.
- P47: [03](03-performance.md) parity rules on real Linux, 30 s warmup and 120 s runs, in-memory and PostgreSQL APIs.

## Linux completion gate (P48)

All phases scheduled before P48 must be DONE with records, including
P49 and P50. Resolve any BLOCKED phases. The owner reviews the summary
and the Go comparison before Windows and macOS work starts.

## After Linux

File sharing (P51), SMTP (P52), and FTP and FTPS (P53) follow P48.
See the [transport plan](07-transport.md#file-and-mail-integrations-after-linux).

Windows and macOS, AI evaluations, desktop Studio, WASM sandbox, microservice mode and service mesh, RedTeam, DevFlow, kernel QUIC, post-quantum crypto, Docker and Kubernetes tooling.

## Open source

Free and open source, no mandatory subscription, self-hosting unrestricted. Licence not yet chosen. The notes list Apache 2.0, MIT or AGPL-3.0. Decide before the first public release. Check the name "Vector2API" and trademarks before publishing.
