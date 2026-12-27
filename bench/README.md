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
