# 📈 Performance

> [!WARNING]
> **The full speed comparison with Go is blocked (P47).** The numbers here come from a **short development gate on WSL2, on one machine**. They are not a final benchmark and not a claim that Vector2API is faster than Go in production.

## 🧪 The P47 gate (WSL2, 22 December 2026)

Source: the P47 row in [`docs/project/PHASES.md`](../project/PHASES.md). The gate used a 5 s warmup and 20 s runs. The full comparison needs a 30 s warmup and 120 s runs, so the gate is shorter than the final method.

| Lane | Result | Rule |
| --- | --- | --- |
| 🦀 Native, in-memory | **Beats Go HTTP/3 at 1 and 64 clients.** The 8-client trials were all invalid (client-bound). | Must beat Go |
| 🐍 Python, in-memory | Peak memory **140 to 230%** of Go | At most 125% |
| 🐘 Python + PostgreSQL | **79 to 81%** of Go at 1 and 8 clients (slower) | Must match Go |

So the gate **does not pass every rule**. Memory is over the limit in the Python and database lanes.

## 📊 Throughput numbers from the project notes

These figures come from the project's development notes. The P47 record does not list them, so check the source before you quote them:

| Lane | Throughput |
| --- | --- |
| Native, in-memory | about **52k req/s** at 64 clients (Go HTTP/3 reference: about **19k**) |
| Python, in-memory | about **33k req/s** (client count not recorded here) |

> [!IMPORTANT]
> Do not write "faster than Go" without this context. The native in-memory lane is ahead of Go in the gate. The Python lane and the PostgreSQL lane are not, and the Python lanes use more memory.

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
| `[server] loop` | Event loop: `uvloop` (default, Linux and macOS) or `asyncio` ([config](config.md#the-event-loop)) |
| `[database] pool` | Connections per worker (default 30) |
| `[database] cache_entries`, `cache_bytes`, `cache_max_ttl` | Result cache of the database layer |
| `[database] replicas`, `replica_max_lag` | Read replicas for `replica=True` queries |
| `[pulse] sample_every`, `enabled` | Tracing sample rate (tracing costs time) |
| `App(limits=Limits(...))` | Connection, queue and time limits (see [routing and web](routing-and-web.md)) |
