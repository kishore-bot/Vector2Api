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

## 🐍 Against FastAPI on Uvicorn (GitHub, 23 December 2026)

Source: the first run of [the trend check](#-the-trend-check-perfyml), commit `9ed269e`, on a shared 4-CPU GitHub machine. One 10 s run per cell. Requests per second:

| Route | Clients | Vector2API HTTP/3 | Vector2API HTTP/1.1 | FastAPI HTTP/1.1 |
| --- | ---: | ---: | ---: | ---: |
| Plain JSON, Python handler | 1 | 10,146 | 743 | 6,586 |
| Plain JSON, Python handler | 8 | 37,674 | 1,054 | 9,350 |
| Plain JSON, Python handler | 64 | 38,586 | 959, with errors | 10,262 |
| 20 database rows, Python handler | 1 | 2,730 | 620 | 1,875 |
| 20 database rows, Python handler | 8 | 8,647 | 995 | 3,490 |
| 20 database rows, Python handler | 64 | 11,538 | 938, with errors | 3,612 |
| 20 database rows, declared route in Rust | 64 | 19,672 | 915, with errors | no such route |

- **HTTP/1.1 was much slower than FastAPI.** That version closed the connection after every answer, and refused more than 32 connections from one address. Both are fixed in 0.2.0. These numbers are from before the fix. The [next section](#-http11-after-the-keep-alive-fix-github-24-december-2026) has the new ones.
- **HTTP/3 was faster:** 1.5 to 4 times FastAPI's requests per second. FastAPI on Uvicorn has no HTTP/3, so this compares two servers over two protocols, not the same protocol.
- Peak memory in these runs: Vector2API with Python 42 to 53 MB, FastAPI 62 to 69 MB, `vector2-server` 8 to 18 MB.

## 🔌 HTTP/1.1 after the keep-alive fix (GitHub, 24 December 2026)

Source: two runs of the trend check, both with the fix. Run A is commit `eee70f6` on an AMD EPYC 7763. Run B is commit `8cbc741` (the files of v0.2.0) on an Intel Xeon Platinum 8573C. Both machines are shared and have 4 CPUs. One 10 s run per cell. HTTP/1.1 over TLS, requests per second:

| Route | Clients | Before the fix | Run A: Vector2API | Run A: FastAPI | Run B: Vector2API | Run B: FastAPI |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Plain JSON, Python handler | 1 | 743 | 6,152 | 4,246 | 8,081 | 6,954 |
| Plain JSON, Python handler | 8 | 1,054 | 32,458 | 5,648 | 58,518 | 8,478 |
| Plain JSON, Python handler | 64 | 959, with errors | 40,837 | 5,749 | 73,499 | 8,676 |
| 20 database rows, Python handler | 1 | 620 | 2,045 | 1,372 | 2,591 | 1,755 |
| 20 database rows, Python handler | 8 | 995 | 6,196 | 2,232 | 8,758 | 3,098 |
| 20 database rows, Python handler | 64 | 938, with errors | 8,478 | 2,790 | 12,246 | 3,860 |
| 20 database rows, declared route in Rust | 64 | 915, with errors | 17,242 | no such route | 26,700 | no such route |

Good:

- **No errors in any cell**, also with 64 clients. Before the fix, 64 clients got errors.
- Vector2API answered more requests per second than FastAPI in every cell that both have.
- Peak memory on HTTP/1.1: Vector2API with Python 42 to 48 MB, FastAPI 61 to 69 MB, `vector2-server` 7 to 13 MB.

Bad, or not proven:

- **With 1 client the lead is small.** In run B, plain JSON is only 16% ahead of FastAPI.
- **HTTP/3 is now slower than HTTP/1.1 under load.** With 64 clients in run B, plain JSON does 37,808 requests per second on HTTP/3 and 73,499 on HTTP/1.1. The declared route does 21,493 and 26,700.
- **More clients add latency.** The database route with a Python handler has a p99 of 0.5 ms with 1 client and 7.3 ms with 64 clients (run B).
- **With 1 client on HTTP/1.1, some time is not explained.** The average time per request is about 0.05 ms higher than the median on every Vector2API route. A few slow requests could cause this, for example when a connection closes after 1,000 requests and a new one opens. The cause is not measured.
- **Run B is not faster code than run A.** The CPU is different, so compare Vector2API and FastAPI only inside one run. The numbers before the fix come from a third run, so that comparison is rough too.
- The load tool shares the CPUs with the server, and each cell ran only once per run. This is a trend, not a final benchmark.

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
