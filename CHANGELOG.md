# Changelog

All notable changes to Vector2API. Versions follow the tags (`vX.Y.Z`). Nothing here is on PyPI until the owner uploads it.

## 0.2.0 (not yet tagged or published)

Changes since the `v0.1.0` pre-release (made on 23 Dec, before the speed work).

### Performance and build
- Rust completion queue for handler results, measured in P71: CPU per response fell 4.7% to 15.1% at 1 to 64 clients (paired runs on the fixed test).
- Shipped builds use a `dist` profile (fat LTO, one codegen unit, no debug info, stripped symbols). Dev and test builds are unchanged.
- Linux x86_64 wheel built with profile-guided optimization (PGO), with a switch to turn it off.
- Measured and not kept: allocator swap (mimalloc), `gc.freeze()` and GC threshold changes for the main server. Recorded in `docs/project/records/P71.md`.

### Packaging and release
- `vector2api` and `vector2-server` are ready for PyPI: `publish.yml` uploads with Trusted Publishing to TestPyPI or PyPI, each behind an environment approval. Nothing is uploaded yet.
- `build-wheels.yml` builds the sdists and wheels (Linux x86_64 and aarch64, macOS arm64 and x86_64, Windows x86_64).
- `release-assets.yml` builds the same files for a GitHub release and attaches them to it.
- Versions set to 0.2.0.

### Framework
- The Python host runs on uvloop (asyncio as the fallback) on Linux and macOS.
- `Repo[T]` repositories, with a query limit.
- Database reads and writes served in Rust for declared operations.
- Protocol adapters (A2A, AG-UI, JSON-RPC, AuthZEN, OGC, CloudEvents, AsyncAPI) and payments (x402, AP2).
- File transfer: WebDAV, resumable uploads, share links, FTP/FTPS client.
- AI: MCP server, agent memory, evals, a Linux sandbox that refuses where it cannot isolate.
- `vector2-server`, a Rust server for the native parts of an app, installed with `vector2api[native]`.

### Security
- WebDAV locks stay inside their tenant and are checked on every write; per-tenant lock cap.
- Sandbox: namespaces on Linux or refuse; kills by PID; read-only devices.
- Release mode refuses insecure settings (see the config rule table).

### Tools
- VS Code extension and Vector Studio, with live logs and the live strip.
- `vector pulse --follow` prints live samples.
- README example is tested.
