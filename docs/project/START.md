# START: how every chat begins

## Chat-start routine

1. Read this file and [PHASES.md](PHASES.md).
2. Find the first phase that is not DONE. Check that its earlier phases are DONE and each has a record in `records/`.
3. Check the repo: `git status --short | head`, `git log --oneline -3`.
4. Read only the design docs that the phase names. Do not read the whole `docs/project/` folder.
5. Write a short plan in the phase record: what you will build, what test will prove it.
6. Build. Test. Record. Update the tracker.
7. If the owner asked a question or for a plan only, answer it. Do not start coding.

## Owner decisions (fixed)

| Topic | Decision |
| --- | --- |
| Name | Vector2API |
| First protocol | HTTP/3 over QUIC. Older protocols come in P41 |
| Languages | Python 3.15 for users. Rust 2024 for the engine. C23 for the stable ABI. C++26 only where it beats Rust |
| Coroutines | Kotlin style (see [06-coroutines.md](06-coroutines.md)) |
| ORM | Automatic (see [08-orm.md](08-orm.md)) |
| Order | Speed proof first (P01 to P05, done). Then P06 and later in order |
| Platform | Linux first. Windows and macOS only after P48 |

## Coding rules

- **Modular crates.** One job per crate. Crates talk through small interfaces (a trait or a C23 function table). No crate reaches into another crate's internals.
- **Small interfaces.** A new public function needs a doc line and one test.
- **Latest stable versions, checked.** Before pinning any tool, crate or package, check its primary source (crates.io, PyPI, the project's release page, official docs). Write the version and the date in the phase record. Do not use versions from memory.
- **Bounded everything.** No unbounded queue, buffer, retry or thread pool.
- **No secret in logs, files or records.**
- **Errors are typed.** Every error has a code and a message that says how to fix it.
- **Unsafe Rust and C/C++ code** needs a comment that states the safety rule, and a sanitizer test.
- **Measured claims only.** A number without a recorded run is a target or a hypothesis. Label it so.

## Build environment

| Item | Rule |
| --- | --- |
| Shell | `wsl -d archlinux` |
| Work folder | `~/vector2` inside WSL. Never build in `/mnt/c` (slow) |
| Go (benchmarks only) | Download again, verify the checksum, install under `~/vector2/tools` |
| Python | 3.15 with `uv`. Maturin runs through `uv` |
| Build output | `~/vector2/target`, never in the repo |
| System packages | Do not change them without the owner's approval |

Source files stay in the repo. Sync or build from the repo path into `~/vector2` as the phase record describes.

## How to finish a phase

1. Run the phase's test command in WSL. Copy the **real command and real output** into `records/Pxx.md`. Keep failed runs too, with what you changed after.
2. Record: tool versions, date, what was built, what was not built, known limits.
3. Run the standard checks that apply: `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `pytest tests`, sanitizer runs for C and C++. The database tests need PostgreSQL: set `VECTOR_TEST_PG` to the folder with `initdb`, here `/usr/bin`.
4. Only if every check passed: set the phase to DONE in [PHASES.md](PHASES.md) and write the next action in the "Next action" line.
5. Record failed and unverified checks. If a phase needs the owner, mark it BLOCKED and continue with independent phases when the owner has authorized that order.
6. Commit a verified phase when the owner asks. Only `dev` and `prod` are kept: work on a short branch, merge it into `dev` when the tests pass, then delete it. Never commit on `prod`: `release-prod.yml` copies `dev` over it. Scan it for keys and personal details. Push or publish only with explicit authorization.

## Stop rules

- The owner authorized local commits on `dev` through P46. P47 and P48 still need the owner.
- Stop if a phase needs a decision that is not in the docs. Ask the owner.
- Stop if a test cannot be run. Record it as BLOCKED. Do not mark it DONE on reasoning alone.
- Stop if a step would delete data, change system packages, or touch files outside the repo and `~/vector2`.
- If the speed gate (P05) fails after two profile and fix rounds, report the true numbers and options. Do not lower the gate.

## Old project

The old Vector Time project was removed on purpose ([records/P00.md](records/P00.md)). Never restore it. The tag `vector1-final` is reference only. Useful old files can be read with `git show vector1-final:<path>`, for example `verification/http_bench/`.
