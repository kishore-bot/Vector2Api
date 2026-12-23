# Changelog

All notable changes to Vector2API. Versions follow the tags (`vX.Y.Z`).

## 0.2.0 (alpha)

Changes since 0.1.0. The 0.1.0 release and its tag were removed on 24 December 2026.

### Rust routes
- Declared get, create, update and delete run in Rust, without Python: `query(Order).get()`, `.create()`, `.update()`, `.delete()`.
- `vector2-server` serves HTTP/1.1, HTTP/2 and HTTP/3, and makes a development certificate.
- `vector run` hands an app that needs no Python to `vector2-server`. Install it with the `native` extra (Linux only).
- A database refusal gives the same answer in Rust as in Python.

### Fixed
- HTTP/1.1 keeps connections alive. Before, every request opened a new TLS connection.
- One address may open 128 TCP connections, not 32. Clients above the old limit were cut off.
- On stop, open TCP connections finish their current request, for at most `[limits] drain`.

### Performance and build
- The Python host runs on uvloop on Linux and macOS, with asyncio as the fallback.
- The database completion queue wakes Python less often. With profile-guided optimization (PGO), it saved 4.7% to 15.1% CPU per response in the [P71](docs/project/records/P71.md) tests, on one WSL2 machine.
- The Linux x86_64 wheel of this release is built with PGO. Its training run is not the one of P71, so its gain can differ.
- Shipped wheels have no debug info and no symbols.

### Security
- `vector2-server` refuses a manifest with missing or unknown keys, and checks the tenant in every row statement.

### Added
- `GET /openapi.json`, on in development only.
- `limit(n)` on the queries of `Repo[T]`.
- Vector Studio: live logs, a live strip, search and color. `vector pulse --follow` prints live samples.
- A 60-second guide, a shop example, and a README example that runs in the tests.
