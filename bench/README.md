# bench

## `release/`: the trained (PGO) wheels of a release

```sh
bench/release/release.sh COMMIT OUT_FOLDER [MODULE...]
```

Run it in Linux (or WSL). It builds the engine and every module that `v2-pack` can pack
(or the named ones and what they need) with counts from real requests.

| Step (`STEP=`) | What it does |
| --- | --- |
| `source` | Takes the commit with `git archive`. The app and the load client come from that commit too. |
| `tools` | Fetches the locked crates; builds `v2-pack` and the load client without any flags. |
| `count` | Counting wheels of the engine and of the modules that the training app loads. |
| `train` | PostgreSQL and the app in two containers without a network; `v2-load` sends the mix. |
| `merge` | `llvm-profdata merge`, then stops unless the engine and each module of the app has counts. |
| `build` | The trained wheels of the engine and of each module. |
| `check` | No path of a computer in a wheel; copies the wheels to OUT_FOLDER; writes `about.txt`. |

Without `STEP` all run. A finished part is skipped, so after a stop (or a time limit) give
the same command again. A new commit starts a new work folder.

**OUT_FOLDER** gets the wheels, `about.txt` (commit, rustc, LLVM, Python, builder image,
SHA-256 of each wheel), `trained.txt` (which library has training counts) and `deps/` (uvloop, which
is not ours). It must be empty or made by this script.

**It needs:** Podman; Git; Python 3.11 or newer; a folder `TOOLS` (default
`$HOME/vector2/tools`) with `rustup/` and `cargo/` holding the toolchain of
`rust-toolchain.toml` and its component `llvm-tools`; the network in the builder container
(system packages, crates, maturin, uvloop); much disk in `V2_RELEASE_WORK` (default
`$HOME/vector2/release`: two builds of everything). Only one run at a time. The containers
are named `v2-release-*` and are removed at the end.

**Settings:** `REPO` (give the main folder when the script stands in a Git worktree made on
Windows), `TOOLS`, `V2_RELEASE_WORK`, `BUILD_IMAGE` (default manylinux_2_28), `MANYLINUX`,
`RUN_IMAGE`, `PG_IMAGE`, `JOBS` (6), `SECONDS_EACH` (6), `CLIENTS` (16).

**How long:** not measured yet. The training itself sends for `40 x SECONDS_EACH` seconds
(10 scenarios; HTTP/3 twice as long as HTTP/2 and HTTP/1.1). Most of the time goes into the
builds: each library is linked with fat LTO.

### The training mix

`release/app`: orders (PostgreSQL) and drafts (SQLite), features with `dto.py`, `model.py`,
`repo.py`, `service.py`, `unit.py`, run in the flavor `release`, every call signed in with a
token of the module `login`. `release/load`: one row, list, own rows, create, change,
statistics, a JSON body of about 100 kB in and out, a streamed answer, a 422, drafts; some
large reads ask for gzip; over HTTP/3, HTTP/2 and HTTP/1.1. A wrong answer stops the build.

A module that the app does not load is built without counts. To train one, use it in the app
and add its requests to `release/load/src/mix.rs`.

Tests: `python -I bench/release/tool_test.py` and `cargo test -p v2-load`.

## `heavy/`: what breaks in a large app under long load

```sh
cargo build --release -p v2-heavy-load        # the load client, once
PY=VENV/bin/python LOAD=target/release/v2-heavy-load \
    bench/heavy/run.sh MINUTES [FEATURES] [WORKERS]   # in Linux or WSL
```

`PY` is the Python of a venv with Vector2API installed, with the modules `db`,
`postgres`, `login`, `roles`, `jobs`, `events` and `compression`. Defaults: 60
features, 8 workers. It needs Podman, `openssl` and the image
`postgres:18.7-trixie` (`PG_IMAGE`; it is never pulled). The exit code is 1 when
a check says FAIL. A first start of the app makes the accounts; the run then
measures a second start.

| File | What it does |
| --- | --- |
| `make.py`, `templates/` | Writes the app: per ten features eight with a table, one with two tables, one without; five routes each. 60 features give 300 routes and 60 tables. The same seed gives the same app. |
| `load/` | The load client (it shares `wire.rs` with `release/load`). Ten tenants, each row carries its tenant; every answer is checked. |
| `drive.py`, `pg.py`, `sample.py` | One run: app, PostgreSQL in a container `v2-heavy-db-*` without a network, seeded rows, load, a stop of the database in the middle, the checks of the data, clean up. |
| `report.py` | The JSON lines of a run into `report.md`, PASS or FAIL for each check with its limit. |

**The load** (of a quiet tenant: `RATE` = 100 requests a second on `CLIENTS` = 4
connections; 60 % HTTP/2, 30 % HTTP/1.1, 10 % HTTP/3): 70 % reads, 20 % writes,
5 % lists of 100, 3 % bodies of 100 kB, 2 % slow clients that send their body
over 10 s. The tenant `t0` sends the same for the first fifth of the run and ten
times as much after it. In the middle PostgreSQL stops for `OUTAGE` = 20 s (at
most a quarter of the run).

Most limits compare the run with its own calm part. The calm part itself must
answer 90 % of the requests that were planned, give up at most 1 % of them and
have a p99 of at most 1 s. After the run every row that a client kept is read
again.

**The results** are in `V2_HEAVY_WORK/run-*/` (default `$HOME/vector2/heavy`):
`report.md`, `load.jsonl` (a line of counts each second, p50, p99 and errors
each 10 s), `samples.jsonl` (memory and CPU of each worker and the connections
each 10 s), `events.jsonl`, `server.log`, `database.log`. Other settings: `SEED`,
`POOL` (10), `PG_MAX` (300), `PG_ARGS` (settings of PostgreSQL), `PORT`.

Memory growth needs 5 minutes of samples in the last two thirds: run 8 minutes
or more, else it says "not judged". With the default pool of a database entry
(30) and 8 workers an app can open 240 connections, more than PostgreSQL allows
by default (100); the test sets `pool = 10` in the app.

Tests of the report: `python -I bench/heavy/report_test.py` (the saved run is in
`heavy/testdata/`, written by `report_test.py save`).
