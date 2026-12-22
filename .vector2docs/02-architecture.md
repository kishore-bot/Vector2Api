# 02 Architecture

## Request flow

```
UDP -> Rust: QUIC/TLS 1.3 -> HTTP/3 -> router -> auth -> validation
            |- native lane:  declared query -> DB -> JSON     (no Python)
            |- Python lane:  PyO3 -> your method -> result
   <- Rust: JSON -> HTTP/3 -> batched UDP send
```

Details of the engine are in [05-engine.md](05-engine.md).

## Language ownership

| Language | Owns | Does not own |
| --- | --- | --- |
| Python 3.15 | Public API, user code (units, handlers, models) | Hot path, I/O |
| Rust 2024 (Tokio, PyO3) | Transport, scheduling, validation, JSON, ORM, security, CLI, MCP | User business logic |
| C23 | Stable ABI header `native/include/vector2.h` for native extensions | Logic |
| C++26 | SIMD kernels kept only if they beat Rust, and an extension SDK using reflection | Anything Rust does as fast |

Checked on this machine: GCC 16.2 accepts C++26 reflection, contracts and `inplace_vector`, but has no `std::execution`. Tokio is the async runtime. Versions are re-checked at each phase ([START.md](START.md)).

## Crates (planned, created from P01)

| Path | Job | Depends on |
| --- | --- | --- |
| `crates/v2-core` | Router, schemas, JSON, error types | nothing internal |
| `crates/v2-transport` | `Transport` trait, QUIC and HTTP/3 provider | v2-core |
| `crates/v2-runtime` | Scopes, deadlines, limits, shutdown | v2-core |
| `crates/v2-python` | PyO3 bridge, async driver | v2-core, v2-runtime, v2-db |
| `crates/v2-native` | C23 and C++26 build, ABI wrappers | none |
| `crates/v2-db` (P17) | PostgreSQL driver, pool | v2-core |
| `python/vector2/cli/main.py` (P13) | `vector` command. No crate of its own, it loads the app in Python | all above |
| `native/include/`, `native/kernels/` | C23 header, C++26 kernels | |
| `python/vector2/` | Python package, folders below | |

## Python package

Folders by job, like the crates. Only `vector2` itself is public: `from vector2 import ...`. The folders are internal and can change.

| Folder | Job |
| --- | --- |
| `core/` | Units, injection graph, plan for the engine, types, errors, contracts |
| `runtime/` | `scope()`, `Flow`, pools, workers, streams, breaker |
| `api/` | `App`: serves units over HTTP/3, API docs, `vector explain` |
| `data/` | Models, queries, `Db`, transactions, pages, `CREATE TABLE` |
| `config/` | `vector.toml`, secrets, the vault |
| `cli/` | The `vector` command and `vector new` |

An app that `vector new` makes has one folder per feature: `features/<name>/models.py` (Model: tables), `schemas.py` (ViewModel: request and answer shapes) and `unit.py` (View: routes and logic). `vector g unit <name>` adds one.

## Module rules

1. A crate exposes a small public surface: traits and plain data types.
2. No cycles between crates. `cargo tree` must show a DAG.
3. Swappable parts sit behind a trait: `Transport`, `Database`, `Codec`, `SecretStore`, `Clock`.
4. Native code never calls Python directly. Only `v2-python` does.
5. Units (user code) follow the same rule: a unit may use another unit only through its public contract. A cycle is a startup error with the path printed.

## Interfaces (short)

```rust
trait Transport { fn serve(&self, h: Arc<dyn Handler>, cfg: TransportCfg) -> Result<Running>; }
trait Handler   { fn call(&self, req: Request, cx: CallCx) -> BoxFuture<Response>; }
```

## Units and contracts

A unit is a class with one public contract and private code, in a file or folder of its own. The contract lists operations (`query`, `command`, `job`, `stream`), their types, permissions and events. See [04-developer-api.md](04-developer-api.md).

| Mode | Meaning | Status |
| --- | --- | --- |
| Single | No enforced boundaries, for small apps: `App(..., boundaries=False)` | P08 |
| Modular monolith | One process, enforced boundaries. Default | P08 |
| Microservices | Units split into services, Saga and outbox | after Linux |

## Swappable provider plan

QUIC runs in Rust first (`quinn` + `h3`, chosen in P02). Kernel QUIC is queued for Linux 7.5 ([Phoronix](https://www.phoronix.com/news/Linux-7.5-Networking-QUIC)). It becomes an optional provider after Linux completion.

## Configuration and state

- Immutable generations: at startup, the plan (routes, schemas, injection graph) is compiled once and shared as `Arc<Plan>`. Hot reload builds a new plan and swaps it.
- Request state is private to its request. Application resources are shared. Config is immutable.
