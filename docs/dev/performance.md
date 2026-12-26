# 📈 Performance

The numbers of version 1.0.0, how they were measured, and where we lose.

> [!IMPORTANT]
> Every number here comes from one laptop or from a shared GitHub machine. Compare the servers inside one table only. The long comparison with Go on real Linux hardware (P47) has not run yet, so do not quote these numbers as "faster than Go".

## 🏁 The same todo API with Go, FastAPI and Spring Boot

Four frameworks and the same contract: tasks, projects, labels, blockers, history and permissions. All servers pass the same 142 checks. Measured on 26 December 2026 with the 1.0.0 wheel that `build-wheels.yml` made from commit `775b020`. The release files come from the same workflow and the same engine code.

- One laptop (i7-11800H, WSL2). HTTP/1.1 over TLS, 32 clients with kept connections.
- The server gets 1 or 4 CPUs, PostgreSQL 18.7 has its own 4, the load client its own 4.
- Three rounds in another order, a new database with the same rows each time, 5 s for each cell after 2 s of warm-up, and 14 s of reads before the first cell because Java needs it.
- 231 runs, 0 errors. Everything else on the computer used at most 0.3 of 16 CPUs.

Requests per second, median of three rounds. The best of the first four columns is bold:

| Work | CPUs | 1.0.0 | Go | FastAPI | Spring Boot | 1.0.0, same lock | 0.4.0 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| One task with all its parts | 1 | **28,770** | 7,639 | 1,739 | 9,113 | - | 25,013 |
| List of 20 tasks | 1 | **14,481** | 7,414 | 904 | 5,815 | - | 13,333 |
| Statistics | 1 | 6,554 | 6,544 | 1,715 | **10,188** | - | 6,342 |
| Mixed, 10% writes | 1 | **8,219** | 4,397 | 1,182 | 3,665 | 3,211 | 7,321 |
| Change a task | 1 | **2,418** | 630 | 403 | 567 | 461 | 2,320 |
| Create a task | 1 | **1,563** | 550 | 403 | 482 | 374 | 1,495 |
| One task with all its parts | 4 | **26,591** | 17,286 | 4,321 | 23,654 | - | 26,033 |
| List of 20 tasks | 4 | 12,927 | 10,735 | 2,342 | **12,951** | - | 12,956 |
| Statistics | 4 | 14,881 | 16,153 | 4,343 | **23,575** | - | 14,138 |
| Mixed, 10% writes | 4 | **10,410** | 4,405 | 2,550 | 4,085 | 3,108 | 10,314 |
| Change a task | 4 | **3,532** | 596 | 422 | 536 | 411 | 3,357 |
| Create a task | 4 | **2,283** | 518 | 408 | 446 | 330 | 2,218 |

One client, one CPU:

| Work | 1.0.0 | Go | FastAPI | Spring Boot |
| --- | ---: | ---: | ---: | ---: |
| One task with all its parts | **3,282** | 2,089 | 979 | 2,001 |
| Create a task | 338 | **513** | 369 | 457 |

Median memory of the servers under load, 1 and 4 CPUs: 1.0.0 38 to 40 and 136 to 137 MB, Go 12 to 15 and 16 to 17 MB, FastAPI 66 to 67 and 240 to 243 MB, Spring Boot 237 to 254 and 303 to 327 MB.

How to read it:

- **Writes are faster because of the lock, not because of the framework.** Our app locks one project or one task. The other three lock all tasks of the tenant for each write. The column "same lock" is our app with their lock: then Go and Spring Boot are faster than we are in all three write rows, and FastAPI is faster for a create.
- **One client that creates tasks** waits longer for us than for the other three. A write runs several statements, one after the other, and a handler in Python.
- **Statistics** is SQL work. Spring Boot is clearly faster there, and Go is a little faster with 4 CPUs.
- **One task and the list** are declared routes, which Rust answers without Python. The other apps run a handler. A Python handler of ours does not get this speed.
- **With 4 CPUs** PostgreSQL uses all of its own 4 CPUs for "one task" and "list", so these rows do not show the limit of our server.
- **Memory:** Go needs the least by far.
- Go, FastAPI and Spring Boot use SQL written by hand, ours uses the ORM.
- **0.4.0 and 1.0.0** run the same app with the published kind of wheel. Most of the gain is the new compiler training, below.

## ⏳ One hour without a pause

The 1.0.0 wheel served a Python handler over HTTP/3 for one hour, with eight clients that never paused, on the same laptop.

- The client checked **99,725,363 answers**, 27,701 a second, with 0 errors.
- The server dropped, cancelled and refused nothing.
- Memory was 47,112 KiB at the start and 47,128 KiB at the end.
- When the clients were gone, no connection, request or task was left.

[P100](../project/records/P100.md) has the numbers and one finding about an open file.

## 🐍 Against FastAPI on GitHub's machine

The [trend check](#-the-trend-check-perfyml) of 26 December 2026, commit `775b020`, AMD EPYC 7763, 4 shared CPUs. One 10 s run for each cell, 0 errors. Requests per second over TLS:

| Route | Clients | Vector2API HTTP/1.1 | Vector2API HTTP/3 | FastAPI HTTP/1.1 |
| --- | ---: | ---: | ---: | ---: |
| Plain JSON, Python handler | 1 | 8,165 | 6,086 | 4,239 |
| Plain JSON, Python handler | 8 | 34,173 | 22,424 | 5,702 |
| Plain JSON, Python handler | 64 | 42,612 | 25,259 | 5,897 |
| 20 database rows, Python handler | 1 | 2,100 | 1,998 | 1,380 |
| 20 database rows, Python handler | 8 | 6,680 | 6,068 | 2,288 |
| 20 database rows, Python handler | 64 | 9,056 | 8,243 | 2,783 |
| 20 database rows, declared route in Rust | 1 | 3,376 | 2,877 | no such route |
| 20 database rows, declared route in Rust | 8 | 11,689 | 9,618 | no such route |
| 20 database rows, declared route in Rust | 64 | 17,262 | 13,092 | no such route |

- FastAPI runs on Uvicorn with uvloop and httptools, one worker. It has no HTTP/3.
- With one client the lead is smaller than with many. Under load, HTTP/3 is slower than HTTP/1.1.
- Most memory: Vector2API with Python 47 to 58 MB, `vector2-server` 11 to 21 MB, FastAPI 61 to 68 MB.
- This check uses a plain release build, without the profile-guided optimization of the published Linux wheel.
- The load tool shares the CPUs with the server. This is a trend, not a final benchmark.

## 🦀 How the engine is built

- **Every wheel:** full link-time optimization, one codegen unit, no symbols.
- **Linux x86_64:** also profile-guided optimization. The build serves real requests first, with a database, login and checked bodies, and the compiler uses what it saw. Compared with the training of 0.4.0, a request needs 2 to 15% less CPU ([P100](../project/records/P100.md)).
- Measured and not used, because they gave too little: BOLT, a build for newer CPUs only (x86-64-v3), and a compiler for the Python code.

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

### Look inside the engine

The public wheels have no symbols. This build has the same optimisation as `release`, with the name, file and line of each function, and frame pointers for cheap call stacks (Linux):

```sh
RUSTFLAGS="-C force-frame-pointers=yes" maturin build --profile profiling --strip false
perf record -F 999 --call-graph fp -p PID -- sleep 10     # PID: the worker process
perf report --no-children                                 # where the time goes
perf annotate -s v2_db::record::write                     # one function, with its source lines
```

It has no profile-guided optimisation, so it is a little slower than the public Linux wheel. Compare two builds of the same kind only.

## 🔁 The trend check (`perf.yml`)

`.github/workflows/perf.yml` runs `scripts/perf/bench.py` on `ubuntu-latest` with a PostgreSQL service. It runs on every push to `dev`, and by hand (Actions → perf → Run workflow) with `duration` (seconds per cell, default 10) and `clients` (default `1,8,64`). It never runs for pull requests and uses no secret. It only reads: the repository, and the artifacts of earlier runs for the comparison.

> [!WARNING]
> Shared GitHub runners are noisy, and the load tool runs on the same CPUs as the servers. These numbers show a **trend between runs**, not proof of speed. P47 stays the speed comparison.

Each peer serves the same tiny app, and the answers are checked before any timing (a wrong answer fails the run):

| Peer | Protocols | Routes |
| --- | --- | --- |
| `vector2-python`: the Python host, uvloop, flavor release | HTTP/1.1 over TLS (`http_tcp = true`), HTTP/3 | `/bench/hello` (plain JSON), `/bench/items` (20 rows read by a Python handler), `/bench/page` (the same rows, a declared page) |
| `vector2-server`: `vector build --native`, no Python | HTTP/1.1 over TLS, HTTP/3 | `/bench/page` |
| `fastapi`: FastAPI on Uvicorn, uvloop, httptools, 1 worker, asyncpg | HTTP/1.1 over TLS | `/bench/hello`, `/bench/items` |

The load tool is [oha](https://github.com/hatoo/oha) 1.17.0, built from its crate (checked against the crates.io checksum), since its release binaries have no HTTP/3. Each cell (peer, protocol, route, clients) starts a fresh server. It gets a warmup, then the timed run, which measures req/s, p50 and p99 latency, errors (non-200 answers and failed requests), peak RSS (`VmHWM`) and the CPU time of the server per request (from `/proc/PID/stat`, without PostgreSQL). The FastAPI versions are pinned with hashes in `scripts/perf/fastapi-requirements.txt`.

The job summary shows the tables. The `perf-results` artifact (kept 90 days) holds `perf.json` with the raw numbers, the versions, the machine and the commit, plus the server logs. The job then compares with the last successful `dev` run. A Vector2API cell that lost more than 15% req/s, or grew more than 15% in peak RSS, is a **warning**, never a failure. Run the workflow again before you act on one.

> [!NOTE]
> GitHub shows **Run workflow** only once `perf.yml` is on the default branch.

Run it locally on Linux (WSL Arch), with your own build, at least in a short form:

```sh
# Vector2API and vector2-server from this tree
python3.15 -m venv ~/perf-vector && ~/perf-vector/bin/pip install dist/*.whl   # maturin build --release --out dist
cargo build --release -p v2-server
# FastAPI peer (optional)
python3.15 -m venv ~/perf-fastapi
~/perf-fastapi/bin/pip install --require-hashes --only-binary :all: -r scripts/perf/fastapi-requirements.txt
# oha with HTTP/3 (or the release binary of oha with --protocols h1)
cargo install oha --version 1.17.0 --locked --features http3

python3 scripts/perf/bench.py run --vector-python ~/perf-vector/bin/python \
  --vector2-server target/release/vector2-server --fastapi-python ~/perf-fastapi/bin/python \
  --oha ~/.cargo/bin/oha --pg-bin /usr/bin --duration 2 --clients 1
```

Without `--db-port`, the script starts a throwaway PostgreSQL with trust auth from `--pg-bin` (as `nobody` in a user namespace when you are root). With `--db-port`, it uses yours: it must accept the user without a password, and the script drops and fills the table `items`. `bench.py compare OLD.json NEW.json` runs the same regression check: it writes the table to `perf-compare.md` (or `--markdown FILE`) and prints a warning line for each cell that crossed 15%.

## Compare the HTTP transports locally

`scripts/perf/p88_network.py` measures the Python-hosted Vector server with
curl. It checks HTTP/1.1, HTTP/2 and HTTP/3 using the same small JSON route
and 1 MiB and 100 MiB uploads and downloads. Start with a successful
untimed preflight and collect repeated rows in a new JSONL file:

```sh
python scripts/perf/p88_network.py --rounds 3 --output protocol-results.jsonl
```

Use `--server-cpus` and `--client-cpus` to place the server and curl lanes on
separate CPU sets. A curl lane near one full core can limit a result even
when total client CPU looks low. Use `--protocol`, `--workload`, and
`--connections` to isolate a case. Use `--perf-data` with one cell and one
round for diagnostic samples. Use `--network netem` inside a disposable
network namespace with a netem qdisc on its loopback interface. Keep build
and test workloads stopped during timing runs.

`scripts/perf/p88_tls.py` separates cold TCP connect, TLS completion and
time to the first HTTP response byte, using a shared certificate and the
same local curl client. Its OpenSSL listener is a TLS reference. The
[P88 record](../project/records/P88.md) documents both experiments and the
limits of single-host measurements.

The HTTP/2 server grants 128 KiB of receive credit per stream and 256 KiB
per connection. P88 measured the per-stream increase on large uploads
with delay and loss while keeping the request deadline and connection
credit unchanged.

## ⚙️ Settings that matter

The release build runs `scripts/perf/first_connection.py` in a clean
environment with its installed Linux x86_64 wheel. It opens eight fresh
TLS connections and checks that the quickest first HTTP/1.1 response takes
less than 30 ms after the handshake. The probe prints readiness time and
process peak RSS for tracking across releases.

| Setting | Effect |
| --- | --- |
| `[server] workers` | Worker processes (default 1) |
| `[server] loop` | Event loop: `uvloop` (default, Linux and macOS) or `asyncio` ([config](config.md#the-event-loop)) |
| `[database] pool` | Connections per worker (default 30) |
| `[database] cache_entries`, `cache_bytes`, `cache_max_ttl` | Result cache of the database layer |
| `[database] replicas`, `replica_max_lag` | Read replicas for `replica=True` queries |
| `[pulse] sample_every`, `enabled` | Tracing sample rate (tracing costs time) |
| `App(limits=Limits(...))` | Connection, queue and time limits (see [routing and web](routing-and-web.md)) |

## 📜 Older measurements

They used older versions, so they stay in the records: [P46](../project/records/P46.md) (first soak), the P47 row of the [phases](../project/PHASES.md) (short comparison with Go over HTTP/3), [P88](../project/records/P88.md) (transports), [P89](../project/records/P89.md) (TLS), [P90](../project/records/P90.md) to [P92](../project/records/P92.md) (database and Python paths).
