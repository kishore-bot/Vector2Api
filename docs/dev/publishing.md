# 📦 Publishing (for the owner)

> [!IMPORTANT]
> 0.3.0 of both packages is on PyPI since 24 December 2026. 0.4.0 is a pre-release on GitHub only. A file there can never be replaced, so every change needs a new version. Every upload needs the approval of the owner.

This page covers the one-time PyPI setup, the order of uploads, and the GitHub release files.

## 🎯 What gets published

| PyPI project | Source | Contents |
| --- | --- | --- |
| `vector2api` | root `pyproject.toml` | The framework and the `vector2._native` extension (Rust, PyO3) |
| `vector2-server` | `crates/v2-server/pyproject.toml` | The Rust server executable, no Python. Linux only |

`pip install "vector2api[native]"` pulls in `vector2-server`. `publish.yml` uploads both in one run, `vector2-server` first, because the `[native]` extra needs it.

Both names were free on PyPI when this page was written (`https://pypi.org/pypi/<name>/json` returned 404). Check again before the first upload.

## 🗂️ The workflows

| File | Starts | What it does |
| --- | --- | --- |
| `build-wheels.yml` | called by the two below, or by hand | Builds the sdists and wheels. Uploads nothing |
| `publish.yml` | by hand only | Builds, then uploads to `testpypi` or `pypi`, each after environment approval |
| `release-assets.yml` | a published GitHub release, or by hand with a tag | Builds the same files and attaches them to that release. Uploads nothing to an index |
| `wheels.yml` | push to a work branch (not `dev` or `prod`), pull requests, `release-prod` | Tests and signs the Windows wheel. Publishes nothing |

Shipped builds use the `dist` profile in `Cargo.toml` (fat LTO, one codegen unit, stripped). The `pgo` input defaults to `true` and enables profile-guided optimization for the Linux x86_64 `vector2api` and `vector2-server` wheels. Set `pgo` to `false` to build both with plain `dist`. The server uses the generic CPU baseline on each architecture. Its Linux aarch64 wheel always uses plain `dist`.

## 🔐 One-time setup: Trusted Publishing

No API token is stored. PyPI trusts GitHub's OIDC login for this one workflow and environment.

1. **TestPyPI** (https://test.pypi.org, *Your account, Publishing*): add a *pending publisher* for `vector2api` and one for `vector2-server`:
   - Owner: `kishore-bot`
   - Repository: `Vector2Api`
   - Workflow name: `publish.yml`
   - Environment name: `testpypi` for `vector2api`, `testpypi-server` for `vector2-server`
2. **PyPI** (https://pypi.org): the same two entries, with environment `pypi` for `vector2api` and `pypi-server` for `vector2-server`.
3. **GitHub** (repository *Settings, Environments*): create all four environments **before the first run**. On each, add yourself as a **required reviewer**. GitHub makes a missing environment by itself, without any protection. Consider limiting `pypi` and `pypi-server` to tags such as `v*`.
4. Do not create a `PYPI_API_TOKEN` or any similar secret.

The environments differ because PyPI refuses two pending publishers with the same repository, workflow and environment. A pending publisher does **not** reserve the name. The first upload creates the project.

## 🚀 Publishing 0.4.0

1. Make sure the tag `v0.4.0` exists and points at the commit you want. Only the owner creates tags.
2. **TestPyPI first.** Actions, `publish`, *Run workflow*, choose the tag in *Use workflow from*, `target` = `testpypi`. Approve `testpypi-server`, then `testpypi`.
3. Check in a clean venv on Python 3.15:
   ```sh
   python3.15 -m venv /tmp/check
   /tmp/check/bin/pip install --index-url https://test.pypi.org/simple/ \
     --extra-index-url https://pypi.org/simple/ "vector2api[native]==0.4.0"
   /tmp/check/bin/vector doctor
   ```
4. **Then PyPI.** Same steps with `target` = `pypi`. Approve `pypi-server`, then `pypi`.

PyPI never accepts a version twice. If the upload fails halfway, bump to `0.4.1` rather than reusing a number.

## 📎 GitHub release files

1. Create the GitHub release for `v0.4.0` (the owner's action).
2. It starts `release-assets.yml` by itself. The optimized sdists and wheels are attached to the release.
3. To rebuild the files for an existing release: Actions, `release-assets`, *Run workflow*, `tag` = `v0.4.0`.

Nothing from this path reaches PyPI.

## ⚡ What the build checks

- Each wheel is installed in a clean venv and `vector2._native` is imported. The Linux `vector2-server` wheel must print usage and must not link Python.
- `vector2api` trains its instrumented build on `tests/test_web_routes.py`, `tests/test_serve_protocols.py` and `tests/test_file_routes.py` before the optimized build.
- `vector2-server` trains its instrumented executable against a temporary PostgreSQL cluster using `scripts/perf/train_server_pgo.py`. It checks the declared page and get, create, update, and delete over loopback HTTPS with HTTP/3 and HTTP/1.1. The server drains on SIGTERM, then the workflow requires nonempty profiles, merges them with the Rust toolchain's `llvm-profdata`, and builds the final wheel with that data.

> [!WARNING]
> The repository CI builds only Linux and Windows. Run `build-wheels` by hand on `dev` before each release: it also builds the macOS wheels and the PGO wheel, and uploads nothing.

## ✍️ Windows wheel signing

`publish.yml` and `build-wheels.yml` do **not** sign the Windows `.pyd`. The signing steps live in `wheels.yml` and need the names in [Releasing](releasing.md). Without a signature, some Windows machines block the import (Application Control). Decide before the PyPI upload whether `0.4.0` ships unsigned on Windows.

## ✅ After an upload

- Check the project page and the file list: two sdists and the wheels for each platform.
- Trusted Publishing uploads carry PyPI provenance attestations. Check them on the file page.
- A file on PyPI can never be replaced. A fix needs a new version.
- Do not publish 0.2.0 or 0.3.0 again: both are on PyPI since 24 December 2026, unsigned on Windows.
