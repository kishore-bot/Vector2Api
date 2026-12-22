# 12 Python and Rust build: free-threaded 3.15t, abi3t, stubs

Date: 2026-12-22. Branch: `worktree-agent-a366373b8cb499fc3` (commits on top of `new-feat`, not pushed).

Versions (checked locally, not from memory):

| Item | Version | Source |
| --- | --- | --- |
| PyO3 | 0.30.1 | `Cargo.lock`; features `abi3t`, `abi3t-py315`, `gil_used` read from the crate source in the cargo registry |
| maturin | 1.16.0 | `pyproject.toml`, `maturin --version` |
| uv | 0.13.15 | WSL |
| CPython GIL | 3.15.2 | uv managed, `cpython-3.15-linux-x86_64-gnu` |
| CPython free-threaded | 3.15.3t | uv managed, `cpython-3.15+freethreaded-linux-x86_64-gnu` (`uv python install 3.15t`) |
| Rust | 1.100.1 | Arch Linux, WSL |

Caution: after 3.15t was installed, `uv python find 3.15` returns the free-threaded build. Pin interpreters by full path when a GIL build is needed.

## 1. Free-threaded CPython 3.15t

### Build and test

- `uv sync` with `--all-extras` fails on 3.15t: the `agents` extra pulls `meteorjson==3.13.0`, which has no free-threaded wheel and does not build (`meteorjson v3.13.0 does not support free-threaded Python`). The 3.15t environment therefore installs `--group dev` plus every extra except `agents` (grpc, graphql, mysql, mongodb, brokers-redis, s3, gcs, azure).
- Consequence: the `agents` code (LangChain, LangGraph, MCP client, sandbox) is not installed on 3.15t, and tests that need it are skipped there. Making `meteorjson` free-threaded is a dependency decision for the owner.
- `sys._is_gil_enabled()` is `False` in the 3.15t test process.

### Test results

| Run | Result |
| --- | --- |
| 3.15t, commit `0c3b67f` (before fixes) | 2396 passed, 1 failed, 43 skipped |
| 3.15t, `258403c` (sandbox fix + gil_used + stubs), full run under load (load average 14 to 17) | 2391 passed, 8 failed, 1 error, 43 skipped |
| The same 8 failed and 1 error, rerun alone | 223 passed, 0 failed (`test_ai_ledger`, `test_cache_views`, `test_db_doctor`, `test_flows_saga`, `test_sqlguard`, `test_tx`) |
| 3.15t, `test_profile.py` + `test_tenants.py`, rerun later | 14 passed |

The 3.15t failures in the full run were subprocess and database timeouts that passed on rerun. They are load flakes, not free-threading failures, but a clean full run on an idle machine is still needed to confirm this.

### 1.1 Race and GIL-assumption review

- **Module marked thread-safe**: `#[pymodule]` was missing `gil_used = false`. Without it, importing `vector2._native` re-enables the GIL on 3.15t. Now `#[pymodule(gil_used = false)]` (`crates/v2-python/src/lib.rs`). The crate compiles and runs on 3.15t with `gil_used = false`, so no `#[pyclass]` needed a GIL-only fix.
- **Rust thread-locals**: `ENCODER` in `database.rs` and `encode.rs` is `thread_local!`, so each thread has its own encoder. No race.
- **Shared Rust state**: `Mutex` and `OnceLock` in `server.rs` and `pipe.rs` guard shared data; `Py<...>` handles are only used with a `Python` token. Nothing found that relies on the GIL for mutual exclusion.
- **Python module state**: a grep of `python/vector2` for module-level mutable containers (`dict`, `list`, `set`, `lru_cache`, `_cache`, `_registry`) found only read-only constant tables (for example `jobs/schedule.py` `_MONTHS`, `_WEEKDAYS`). `runtime/pools.py` `Pool` guards its counter and executor with a `threading.Lock`.
- **Real bug found (resource leak, exposed by 3.15t)**: `python/vector2/ai/sandbox.py` killed the child on timeout or output cap and then called `process.wait()`. The cut-off stdout and stderr pipes stayed open, so an asyncio transport leaked. On 3.15t the leaked transport was finalized inside a later test's `gc.collect()`, which failed `tests/test_scope.py::test_a_thousand_scopes_leave_nothing_behind`. Fix: `process.communicate()` instead of `wait()` on both paths. Verified: `tests/test_sandbox.py` plus `tests/test_scope.py` went from 1 failed to 36 passed. Bisection (test files sorted before `test_scope.py`) pinned the source to `test_sandbox.py`.

### 1.2 Timing-sensitive tests (not changed)

These failed in some full runs and passed when rerun, while the machine ran other agents' jobs (load average 8 to 15 on 16 cores):

- `tests/test_profile.py::test_real_worker_reports_the_slow_workload[*]`: the profiler's 2-second window ended before the test's `curl` calls under load.
- `tests/test_tenants.py::test_scoped_crud_and_references` (setup `DeadlineExceeded`) and `::test_1000_mixed_http3_requests` (577 of 1000 completed): load.
- `crates/v2-transport` unit test `graph_http::tests::a_timed_out_worker_keeps_its_planner_slot_until_it_returns`: a 100 ms deadline can expire before the blocking task starts, so `started.await` gets `RecvError`. It passed 3 of 3 when run alone. This is a test-design flaw in code this work does not touch; reported, not changed.

### 1.3 Threads or processes for `@on(cpu)` on 3.15t (measured)

`python/vector2/runtime/pools.py` runs `cpu` work in a `forkserver` process pool. Measured on the same machine (load about 1), 8,000,000 loop iterations split over 4 workers, best of 3 (`pool-bench.py`):

| Interpreter | 1 thread | 4 threads | 4 processes (forkserver) | Threads speedup | Processes speedup |
| --- | --- | --- | --- | --- | --- |
| 3.15.2 GIL | 0.688 s | 0.462 s | 0.141 s | 1.49x | 4.89x |
| 3.15.3t | 0.583 s | 0.143 s | 0.167 s | 4.06x | 3.49x |

Reading: on 3.15t, threads match or beat processes for pure CPU work and avoid argument copying. Recommendation: keep processes as the default for `cpu`, because they isolate state and copy arguments, which threads do not. Add an opt-in thread backend for 3.15t only, with a rule that the function must be pure. Not implemented here: it changes the isolation contract of `@on(cpu)`.

### 1.4 GIL build (default) at the same commit

`agent-test.sh ft --rust` at `258403c` (3.15.2 GIL, `Py_GIL_DISABLED=0`):

- `cargo fmt --check`: ok. `cargo clippy --workspace --all-targets -- -D warnings`: exit 0.
- `cargo test --workspace` (with `VECTOR_TEST_PG` set): every suite passed except `v2-transport` `graph_http::tests::a_timed_out_worker_keeps_its_planner_slot_until_it_returns`, which passed 3 of 3 when run alone (section 1.2).
- pytest, full run under load: 2398 passed, 15 failed, 1 error, 34 skipped. The 16 failing tests were in 14 files (agent setup and permissions, auth, batch, dev, saga, guard store, job processes and schema, locks, MCP CLI, tenant uniqueness, transactions, job store). Rerun alone on the GIL venv: 179 passed, 0 failed.
- Not yet a clean full GIL run. The machine was shared with other agents' LLM and Rust jobs (load 14 to 17). Recommended: one full run on an idle machine before merging.

## 2. abi3t wheel (one wheel for 3.15 and 3.15t)

### Build

- Cargo feature `abi3t = ["pyo3/abi3t-py315"]` in `crates/v2-python/Cargo.toml`. It is off by default.
- Build: `maturin build --release --features abi3t -i <python3.15t>` (run in the work folder).
- Result: maturin 1.16.0 wrote `vector2api-0.1.0-cp315-abi3.abi3t-manylinux_2_39_x86_64.whl`. The tag names both the GIL stable ABI and the free-threaded stable ABI, so one file serves both.
- The default wheel stays full-API: `cp315-cp315` for GIL and `cp315-cp315t` for 3.15t.

### Smoke test (same wheel file in both interpreters)

| Interpreter | Output |
| --- | --- |
| 3.15.2 GIL (`uv venv --python .../cpython-3.15-linux-x86_64-gnu/bin/python3.15`) | `3.15.2 | Py_GIL_DISABLED: 0 | GIL enabled: True`; 28 public native names; `new_key()` returns 32 bytes |
| 3.15.3t | `3.15.3 | Py_GIL_DISABLED: 1 | GIL enabled: False`; 28 public native names; `new_key()` returns 32 bytes |

### Speed: limited API (abi3t) against full API

Micro-benchmark (`bench.py`): one thread, 200,000 `encode()` calls and 100,000 `guard_sql()` calls, best of 5. Load averages 3 to 6 from other agents, so the numbers swing by up to 2x between runs. Two runs shown:

| Build | encode ops/s (run 1 / run 2) | guard_sql ops/s (run 1 / run 2) |
| --- | --- | --- |
| GIL, full API | 2,094,237 / 1,829,014 | 13,996,154 / 13,493,667 |
| GIL, abi3t | 1,312,840 / 1,434,967 | 9,061,012 / 6,678,355 |
| 3.15t, full API | 1,207,721 / 1,148,295 | 13,553,660 / 11,104,702 |
| 3.15t, abi3t | 1,440,391 / 1,157,847 | 13,391,988 / 11,939,698 |

Reading: on the GIL build, abi3t was slower in both runs (encode about 22 to 37% slower, guard_sql about 35 to 50% slower). On 3.15t the difference is within the noise. Recommendation: keep abi3t optional, as the brief asks. Use it when one wheel for both interpreters matters more than the last 20 to 40% of speed. This is not a measured request-path result: the full HTTP path was not benchmarked under controlled load.

Also measured (same runs): a pure-Python control loop on 4 threads ran 2.1x to 4.4x faster than on 1 thread on 3.15t, and about 1x on the GIL build.

Memory: the RSS of the benchmark process (`rss_kib` in `bench.py`) was about 36 MiB on the GIL builds and 44 to 49 MiB on 3.15t, so the free-threaded build used about 20 to 35% more.

## 3. Type stubs for `vector2._native`

- `maturin generate-stubs` (maturin 1.16.0) needs `-F pyo3/experimental-inspect`. With it, the command ran, but it wrote only `def __getattr__(name) -> Incomplete` and no names. Not used.
- Used instead: `python/vector2/_native.pyi`, written from the module's runtime signatures (`inspect.signature`, 28 public names: 8 classes, 20 functions). Types the module does not state are `Any`.
- `tests/test_native_stubs.py` (3 tests) checks that the stub names every public name of the built module and that function and constructor parameter names match. It passed on 3.15t (3 of 3).
- Open: once PyO3's introspection emits types, switch the generator and let the test also compare types.

## Commands

```
# GIL default suite (per AGENTS.md): git archive HEAD, then agent-test.sh ft --rust
# 3.15t suite: uv python install 3.15t; uv sync --group dev --extra grpc --extra graphql --extra mysql --extra mongodb --extra brokers-redis --extra s3 --extra gcs --extra azure; pytest -W error tests/
# abi3t wheel: maturin build --release --features abi3t -i <python3.15t> -o <dir>
```
