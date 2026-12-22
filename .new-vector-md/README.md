# Vector2API: the new design (after Linux)

This folder holds the design for what comes **after the Linux sign-off (P48)**.

- **Nothing in this folder is built before P48.** Before P48, only the phases in [../.vector2docs/PHASES.md](../.vector2docs/PHASES.md) are built.
- These files are design. They hold no implementation code, only short examples of how app code would look.
- An AI tool working on a phase must not build anything from here unless that phase is listed in `PHASES.md`.

## Labels

Every idea has one label:

| Label | Meaning |
| --- | --- |
| **Built (Pxx)** | Exists in the code on `dev` |
| **Planned (Pxx)** | Already a phase in `PHASES.md` |
| **After Linux** | Agreed by the owner, built after P48 |
| **New** | A proposal. Needs the owner's yes before it becomes a phase |

## Files

| File | Topic |
| --- | --- |
| [01-principles.md](01-principles.md) | Goal, rules, the small language, the control map, what we drop |
| [02-project-shapes.md](02-project-shapes.md) | MVVM monolith, modular monolith, modular microservices |
| [03-core-and-addons.md](03-core-and-addons.md) | Small core, add what you need with one command |
| [04-config-security.md](04-config-security.md) | `vector.toml`, the dev, uat and release flavors, secrets |
| [05-feature-parity.md](05-feature-parity.md) | Spring Boot, Go and FastAPI features, in a simpler form |
| [06-performance.md](06-performance.md) | Measure, then move hot paths to Rust |
| [07-data-and-storage.md](07-data-and-storage.md) | Built-in repository, more databases, S3, GCS and Azure storage |
| [08-ai-agents-memory.md](08-ai-agents-memory.md) | MCP, agents, memory, the external coding agent |
| [09-protocols.md](09-protocols.md) | AI, agent, data and background-work protocols |
| [10-roadmap.md](10-roadmap.md) | Order of the after-Linux phases |
| [11-editor-extension.md](11-editor-extension.md) | VS Code extension and Vector Studio (our own API screen instead of Swagger UI) |

## Owner decisions so far

| Question | Decision |
| --- | --- |
| Name | **Vector2API** ("Vector Time" was the old vision name) |
| When the new ideas are built | All after Linux (P48) |
| Repository style | Built-in generic repository `Repo[T]`, custom class only when needed |
| Storage | One `Storage` type. S3, GCS, Azure or local disk is chosen in `vector.toml`, the app code stays the same |
| Publishing on PyPI | Only after the needed features. The owner decides when |
| Payments protocols | Need an owner decision on providers before any work |

## Open decisions

1. Default project shape for `vector new`: monolith or modular monolith?
2. Which extra databases come first: MySQL, SQLite or MongoDB?
3. Should Vector Studio also show Pulse (live requests and traces), or keep that in the dashboard?
4. Which storage provider to support first: S3 or GCS?
