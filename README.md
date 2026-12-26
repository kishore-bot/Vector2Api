# Vector2API 2.0

A backend framework: you write simple Python, a Rust engine does the work.

> In development. Nothing is published yet, and the API may change.

- **Small engine.** HTTP/1.1, HTTP/2 and HTTP/3, routes, checks, dependency injection and settings.
- **Everything else is a module.** Add only what you need, for example `vector2 install postgres`. The install command and the modules are not built yet.
- **Rust runs it, Python describes it.** A route that needs no Python code never runs Python.

| Folder | Content |
| --- | --- |
| `engine/` | The engine that every app has |
| `modules/` | One folder for each module, with a `module.toml` that says what it needs |
| `docs/` | One page for each feature that works |
| `examples/` | Small apps |
| `bench/` | Speed tests |

License: Apache-2.0
