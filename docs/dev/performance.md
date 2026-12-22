# 📈 Performance

> [!WARNING]
> **The speed test against Go is blocked (P47).** The numbers below are development evidence from **WSL2 on one machine**. They are not a final benchmark and not a claim that Vector2API is faster than Go in production.

## 🧮 What was measured

| Lane | What runs in the request | Result (WSL2, development) |
| --- | --- | --- |
| Native, in-memory | Rust engine answers from memory, no Python in the hot path | About **52k req/s** at 64 clients (Go HTTP/3 reference about **19k** at 64 clients) |
| Python, in-memory | Python unit handles each request | About **33k req/s** |
| Python + PostgreSQL | Python unit reads and writes PostgreSQL | **Slower than Go** at 1 and 8 clients |

Memory: the Python lane uses about **2x** the memory of the Go reference.

Read these numbers with this context:

- They are one machine, one OS (WSL2), one run per lane. No repeat runs and no confidence intervals yet.
- The native lane has no Python in it. It is not what a typical unit does.
- The PostgreSQL lane is where most real apps spend their time, and it is currently slower than Go at low concurrency.
- The comparison is not yet done under the agreed method (P47).

> [!IMPORTANT]
> Do not write "faster than Go" without this context. The native in-memory lane is faster. The Python and PostgreSQL lanes are not, yet.

## 🛠️ Measure it yourself

The benchmarks are in `tests/`:

| File | Measures |
| --- | --- |
| `bench_request_cpu.py` | CPU cost per request |
| `bench_tcp_http.py` | HTTP over TCP |
| `bench_events.py`, `bench_jobs.py`, `bench_pulse.py` | Events, jobs, tracing overhead |
| `bench_sqlguard.py`, `bench_method_cache.py` | Database guard and method cache |
| `bench_auth.py`, `bench_tenants.py`, `bench_batch.py` | Auth, tenants, batch |

Profile a local worker with `vector profile cpu|memory|concurrency|io app.py`. See the Pulse traces with `vector dashboard` and `vector pulse`.

## ⚙️ Settings that matter

| Setting | Effect |
| --- | --- |
| `[server] workers` | Worker processes (default 1) |
| `[database] pool` | Connections per worker (default 30) |
| `[database] cache_entries`, `cache_bytes`, `cache_max_ttl` | Result cache of the database layer |
| `[database] replicas`, `replica_max_lag` | Read replicas for `replica=True` queries |
| `[pulse] sample_every`, `enabled` | Tracing sample rate (tracing costs time) |
| `App(limits=Limits(...))` | Connection, queue and time limits (see [routing and web](routing-and-web.md)) |

## 🧭 Targets

The design targets are in the project design notes. They are targets, not results.
