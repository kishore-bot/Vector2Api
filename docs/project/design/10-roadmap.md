# 10. Roadmap after Linux

Before P48 nothing here is built. After P48, these groups are turned into phases in `PHASES.md`, one at a time, when the owner says. The numbers after P57 are placeholders.

## Order

| Step | Group | Contents | Depends on | File |
| --- | --- | --- | --- | --- |
| 0 | Finish Linux | P47 (speed against Go), P48 (sign-off) | P46 | `PHASES.md` |
| 1 | Already planned | P51 file sharing, P52 mail, P53 FTP | P48 | `PHASES.md` |
| 2 | Web basics | P57: CORS, upload, sessions, compression, HTTP client, metrics, Docker | P38 to P41 | [05](05-feature-parity.md) |
| 3 | Fundamentals for developers | Middleware, start and stop hooks, named rule sets, `vector explain` for one operation, `mcp=False` | P07, P09 | [01](01-principles.md), [05](05-feature-parity.md) |
| 4 | Data | `Repo[T]`, `Storage` with local, S3, GCS, Azure | P18, P20 | [07](07-data-and-storage.md) |
| 5 | Config | Secret backends, release rules, key rotation, `vector config explain` | P15, P16 | [04](04-config-security.md) |
| 6 | Shapes and add-ons | `--shape`, `vector add`, `vector split` | P08, P40 | [02](02-project-shapes.md), [03](03-core-and-addons.md) |
| 7 | Background work | Flows (sagas), webhooks, locks, schedule policies, batch, brokers | P35, P36 | [09](09-protocols.md) |
| 8 | AI | Agent memory, MCP improvements, `@agent`, evals, sandbox, external coding agent | P49, P50 | [08](08-ai-agents-memory.md) |
| 9 | Protocols | P54 (A2A, AG-UI, JSON-RPC and others), P55 (AuthZEN, OpenTelemetry, CloudEvents, AsyncAPI), P56 (MQTT, PostGIS, OGC API) | P49 | [09](09-protocols.md) |
| 10 | More databases | SQLite, MySQL, MongoDB | Step 4 | [07](07-data-and-storage.md) |
| 11 | Performance | Move the measured hot paths to Rust | P47 | [06](06-performance.md) |
| 12 | Developer features | Tests for free, API versioning, accounts, flags, i18n, audit | Steps 2 to 4 | [05](05-feature-parity.md) |
| 12b | Editor extension | VS Code extension and Vector Studio (in VS Code and at `/studio`): run, debug, call APIs, timing, SQL, events, scenarios | P13, P14, P31, P39 | [11](11-editor-extension.md) |
| 13 | Publish | PyPI as an alpha. Decide the import name first (`vector2` is taken on PyPI) | Owner decision | |

## Rules for every phase

- Same as before: real commands and output in a record, failures included.
- Each new feature comes with a side-by-side example against Spring Boot, Go or FastAPI ([05](05-feature-parity.md)).
- Each new feature has a row in the control map ([01](01-principles.md)).
- An app that doesn't use a feature pays nothing for it.
- No owner name, email or location in any file.
