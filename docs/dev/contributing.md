# 🤝 Contributing

Thank you for helping. Small, well-tested changes are the easiest to review. [What stays the same in 1.x](stability.md) says which names must not change.

## 🗂️ Repository layout

| Path | Contents |
| --- | --- |
| `python/vector2/` | The Python package. CLI in `python/vector2/cli/` (commands only), what the commands, the Guard and the MCP server share in `python/vector2/devtools/` |
| `crates/` | Rust crates: `v2-core`, `v2-dashboard`, `v2-db`, `v2-native`, `v2-python` (PyO3 module), `v2-transport`, `vector2-sdk` |
| `native/` | C and C++ headers (`native/include/`) for the native SDK |
| `tests/` | pytest tests and benchmarks |
| `examples/` | Example apps and scenarios |
| `editors/vscode/` | VS Code extension |
| `docs/` | These docs (`docs/dev` for developers, `docs/ai` for AI tools) |
| `llms.txt`, `llms-full.txt` | Machine-readable docs for AI tools |

## 🔧 Build

Build on Linux. WSL is fine on Windows.

```sh
uv sync                  # builds the Rust extension with maturin and installs dev dependencies
uv run pytest tests      # Python tests (some need PostgreSQL)
cargo test               # Rust tests (workspace)
```

The Python package is built with `maturin` (`pyproject.toml`, `[tool.maturin]`). The module is `vector2._native`.

Python 3.15 is required (`requires-python = "==3.15.*"`).

## ✅ Before you open a pull request

1. Run the tests that your change touches, and `vector test` for the project.
2. Run `vector check` on any example you changed.
3. Update the docs in `docs/dev/` if you changed a command, flag, config key or public name. Check every name you write against the code.
4. Keep each change small and focused. One topic per pull request.
5. Do not add personal names, emails or locations to code, docs or examples. Use neutral examples such as orders, farms and notes.

## 📏 Rules

- **Docs match the code.** Every function, class, decorator, command, flag and config key in a doc must exist in the code. If it is planned and not built, say `Planned`.
- **No secrets in Git.** Keys, tokens and passwords go in the vault (`vector secrets`). `.env`, `*.pem`, `*.key` and `*.p12` are ignored.
- **Errors are typed.** Raise the framework's errors (`NotFound`, `Conflict`, `Invalid`, `Forbidden`) so the engine maps them to the right status.
- **Agent-safe by default.** New operations need an `allow=` permission. Expose them to MCP only on purpose.

## 🗺️ Planning docs

The design notes that drive the roadmap live in [`docs/project/`](../project/) (phase status, records and architecture) and [`docs/project/design/`](../project/design/) (the newer design). Read them for the reasons behind a decision. When the notes and the code disagree, the code is what runs today.

## 📜 License

See [`LICENSE`](../../LICENSE). By contributing you agree that your change is licensed under it.
