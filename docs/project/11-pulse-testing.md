# 11 Pulse and testing

Phases: P31 to P34. Pulse is the name for runtime records, traces and the profiler.

## Execution records (P31)

Pulse records selected HTTP/3 requests in each server worker. Configure it
in vector.toml.

```toml
[pulse]
enabled = true
sample_every = 0
slow_ms = 100
capacity = 256
persist = true
retention = 2048
```

Pulse is opt-in. Once enabled, the default keeps errors, overloads,
cancellations and requests at or above the slow threshold. Set
`sample_every` to a positive integer to also sample one in that many
requests. A value of 1 selects every request.

| Primitive | Content |
| --- | --- |
| Record | Request ID, registered route, status, outcome, duration, cached process RSS, in-flight requests and tenant pseudonym |
| Span | Timing for admission, security, validation, endpoint, database, cache, worker-pool wait, serialization and response |
| Event | Slow request, slow query, overload, cancellation, deadline, retry or manual marker |
| Snapshot | Recent execution records, loss counters, server counts and available pool statistics |
| Profile | CPU, memory, hotspots (P32) |

Call `server.pulse_snapshot()` while serving for worker-local state. Run
`vector pulse --limit 100` at the project root to read persisted records as
JSON, oldest to newest. SQLite lives in `.vector/pulse.sqlite3`. The
background writer flushes periodically and at shutdown. Its session ID
distinguishes records from different workers and restarts. Set
`persist = false` to use only memory. Retention is shared across writers
to the same local store.

Only fixed timing fields, bounded registered route templates and typed
events enter the record. Raw URLs, headers, query values, body values, SQL,
row data, exception text and user IDs are excluded. Tenant pseudonyms use
worker-local randomness and are unsuitable for joining across workers.
Keep private values out of route declarations. `from vector2 import pulse`
and `pulse.mark("checkpoint")` add a marker during a handler. The label is
discarded even when it comes from request input.

A worker holds up to `capacity` records, at most 64 spans and 32 events per
request. A contended writer drops a record and exposes the loss count.
Records may also be overwritten before SQLite sees them. RSS is a process
sample. Job spans depend on the later job runner, and OpenTelemetry export
is optional future work. See the P31 record for the CPU measurement.

## Profiler (P32)

Run `vector profile cpu app.py --seconds 10 --output profile.html` from
the development project, then send requests to the printed loopback URL
during the capture. For HTTP/3 clients, use the printed temporary certificate.
The command launches one dev worker for 1 to 60 seconds. Use `--port` if
your load client needs a fixed port. The port defaults to an available one.
A profile can run application startup code and connect to dev services, so
choose the development configuration you want to measure.

| Mode | Shows |
| --- | --- |
| `cpu` | Python on-CPU stacks and separate Rust checkpoint stacks from HTTP/3, native queries, database and kernel call sites |
| `memory` | RSS, sampled peaks, Python allocations still traced at the end, and change in allocated block count |
| `concurrency` | Peak concurrent requests, worker usage, queue pressure, database pool waiters and event-loop lag |
| `io` | Database, cache and network span timings, measured file latency, and Linux process I/O counters |

Every mode writes terminal measurements and an offline HTML flame graph.
The default output name is unique. An explicit output path must be new.
The worker keeps request traces in memory for the duration of the run.
Reports omit request values, file paths in stacks and exception text.
Keep credentials out of code identifiers. `pulse.measure("file")`,
`pulse.measure("lock_wait")` and `pulse.measure("outside")` measure
additional steps with fixed labels. For example, wrap the call to acquire
a lock and put the protected work outside that measured block.

CPU sampling uses the CPython 3.15 stack reader against the command's own
child. Kernel permissions may make Python samples unavailable. Rust
checkpoint counts show which native paths were reached during profiling.
They do not estimate CPU time inside C or C++ functions. Memory growth and
loop stalls are diagnostic signals and require follow-up to establish a
leak or deadlock. Histograms use logarithmic buckets, and inclusive span
times may overlap. Native backtraces and allocation tracing can affect
performance. Normal serving leaves the profiler off.

## Terminal dashboard (P33)

Run `vector dashboard` at the app's project root. Ratatui refreshes the
local view about once per second. Enable `[pulse]` with
`enabled = true` and `persist = true` to collect live worker metrics and
persist execution records in `.vector/pulse.sqlite3`.

| Key | View |
| --- | --- |
| 1 | Runtime rates, sampled p99, CPU, process memory, Python queue depth and retained-record loss |
| 2 | Execution explorer with a span tree and typed events for the selected request |
| 3 | Static unit dependency graph |
| 4 | Local worker database pool usage, waits and timeouts |
| 5 | Redacted Guard decisions and recent security or runtime anomalies |

Use the arrow keys to navigate and `q` or Escape to quit. For a plain text
snapshot, use `vector dashboard --once --view runtime`. Snapshot width and
height can be set with `--width` and `--height`. The dashboard also works
with stored traces after a worker stops. Live rows expire within seconds
when a worker stops publishing. The p99 uses the bounded set of retained
records, so Pulse sampling and retention affect it. CPU totals can exceed
100% when several threads or workers are active.

`vector graph deps` and `vector graph routes` print the local declarations
without importing the app. Dynamic wiring can be absent. The dashboard
reads local files, including SQLite. It omits request values and database
connection settings and leaves the application and PostgreSQL untouched. Browser
Studio and IDE plugins are after Linux.

## Test tools (P34)

`vector test` runs pytest tests in the current Linux project. Install pytest
in the same Python environment as Vector. Use normal pytest test files
or place decorated scenarios in `test_*.py` or `scenario_*.py`.

```python
from vector2.testing import TestApp, expect, scenario
from app import app

@scenario
async def hello():
    async with TestApp(app) as client:
        response = await client.call("Hello.greet", {"name": "Lee"})
        expect(response).success().equals({"text": "Hello, Lee!"})
```

Scenarios can use pytest fixtures and parametrization. TestApp serves real
HTTP/3 on loopback with a temporary TLS certificate and an ephemeral port.
It closes the server and removes the certificate when the context exits.
Use `expect(reply).failure(403, "E_FORBIDDEN")` to test permission refusals.

| Capability | Plan |
| --- | --- |
| Unit and integration | `vector test` discovers both |
| Isolated database | `vector test --database`, optionally with `--app` |
| Parallel run | `--jobs 2` for independent tests, with pytest-xdist installed |
| Contract and security tests | Mark tests with pytest.mark.contract or pytest.mark.security and select by flag |
| Load and stress tests | After Linux (bench tools exist from P02) |
| Property and fuzz tests | After P34, optional |
| Replay of failed cases | `--replay` uses pytest's last-failed cache |
| Suggested tests from the unit graph | After Linux |
| Mocked AI model tests | After Linux (AI tools) |
| Coverage and watch | `--coverage` with pytest-cov, `--watch` to rerun after edits |

`--database` starts a private PostgreSQL cluster with a Unix socket and
an ephemeral password. Install PostgreSQL or set `VECTOR_TEST_PG` to the
directory with `initdb` and `postgres`. The worker overrides Vector's
database config in the dev process. It applies recorded migrations after
checking them against the app. Without a history it builds the test schema
from the models. The `vector_database` fixture exposes settings for the
same cluster. In watch mode each run gets a fresh cluster. Database runs
stay serial. Integration, security and performance selections also stay
serial. With several workers, mark tests that share resources so the
runner can keep them out of the parallel selection.

Run trusted project tests. They can use OS resources and services outside
Vector's database provider. The isolated database provisioner manages
only its own PostgreSQL cluster. If a test launches an app subprocess,
keep it pointed at the test environment or use TestApp in the worker.
Without `--database`, tests use their ordinary development configuration.
The runner loads pytest plugins explicitly for coverage and parallelism.

Try the orders scenario in this repository with
`vector test examples/test_orders_scenario.py --integration`.

## Engine tests (all phases)

`cargo test --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`, `pytest tests`, ASan and UBSan for C and C++ ([START.md](START.md)).
