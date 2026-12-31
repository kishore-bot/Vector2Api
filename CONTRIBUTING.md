# Contributing

Thank you for helping. Small changes are the easiest to take.

## Before you start

- **A weak point in security?** Not here: [SECURITY.md](SECURITY.md).
- **A mistake?** Open an [issue](https://github.com/kishore-bot/Vector2Api/issues) with a
  small app that shows it, what you expected and what came. For a failure or a loss of speed
  of the engine, add the text of [`vector2 report`](docs/report.md).
- **A new feature?** Open an issue first, so that nobody works for nothing.

## Set up

You need Linux or Windows on x86-64, Python 3.15, [uv](https://docs.astral.sh/uv/) and
Rust; [rust-toolchain.toml](rust-toolchain.toml) names the version. The page and the
extension for VS Code need [Bun](https://bun.sh) 1.5 or newer. The engine also runs on
Python 3.13 and 3.14: `V2_VERSION=3.13 bash tests/fixtures.sh` runs the tests there.

```sh
git clone https://github.com/kishore-bot/Vector2Api.git
cd Vector2Api
git switch pre-release
cargo test -p v2-config        # the tests of one part
```

Tests that need PostgreSQL, Valkey or Kafka run only when you give their address.

## Rules for the code

- The work is done in Rust. Python only declares: classes, types and decorators.
- Every change has a test that fails without it.
- `cargo clippy` says nothing, and new code looks like the code around it.
- A message to the user says what is wrong and what to do, in plain words.
- No key, password or real data of people, in no file and in no test.
- A feature that changes has its page in [docs/](docs/) changed too.

## Pull requests

Send them to the branch **`pre-release`**. `release` holds only what was released and is
written new each time. One pull request does one thing and says why. For a first
contribution the maintainer starts the checks by hand.

Your contribution is under the [Apache-2.0](LICENSE) license, as the rest.
