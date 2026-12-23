# 🧩 VS Code extension

> [!NOTE]
> The extension is **0.1.0**. On 23 Dec 2026 its 87 unit tests passed, and 99 tests passed in VS Code's own test host, 10 of them against a real project made with `vector new`. It is not published to any marketplace. Build it from `editors/vscode/`.

The extension runs the `vector` CLI and reads its JSON. It holds no framework logic, so the editor and the framework cannot disagree. Nothing leaves your machine.

Full feature list, settings, views and build steps: [`editors/vscode/README.md`](../../editors/vscode/README.md).

## ✨ What you get

| Feature | Command |
| --- | --- |
| ▶️ Run the app | **Vector2API: Run app** (`vector dev app.py`) |
| 🐞 Debug | **Vector2API: Debug app** (adds a `debugpy` launch config, needs the Python Debugger extension) |
| 🗺️ Operations view | Units, then routes, with access and a Rust mark for declared routes that need no Python. Click to go to the code |
| 🔎 Explain hover | Access, transaction, middleware, cache, MCP, rules, and Rust or Python |
| ⚠️ Problems | **Vector2API: Check** (`vector check --json`), also on save |
| 🧪 Tests | Runs `vector test` from the Test view |
| 🧱 Generators | **Vector2API: New unit** (`vector g unit`) |
| 🔐 Secrets | **Vector2API: Secrets**. Values go through a hidden box and standard input |
| 📤 Export | **Vector2API: Export** (OpenAPI, Postman, Bruno) |
| 📋 Copy as curl | From a route in the view or the Studio. The token stays `$VECTOR_TOKEN` |
| 🖥️ Vector Studio | Route explorer with search, request panel with bodies from OpenAPI, answer with status, time and headers, history, scenarios, API diff, errors, MCP view, load test, live streams |

## 🎛️ Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `vector2api.cliPath` | empty | Path to the `vector` command |
| `vector2api.studio.url` | `https://localhost:8443` | Base URL of the running app |
| `vector2api.studio.caFile` | empty | Certificate to trust. Empty uses the project's dev certificate |
| `vector2api.studio.identities` | `[]` | Identities for "Call as". No tokens here |
| `vector2api.requestTimeoutSeconds` | `10` | Seconds to wait for one call |
| `vector2api.checkOnSave` | `true` | Run `vector check` after saving a Python file |

## 🔒 Rules that protect you

- Tokens are stored in VS Code's secret storage and passed to the CLI as `VECTOR_TOKEN`. They are never shown and never put on a command line.
- Saved requests in `.vector/requests/` hold no tokens. A new project ignores `.vector/` in Git; Studio says how to commit the requests anyway.
- A call to a host other than this computer asks for confirmation.
- Vector Studio's page uses a strict Content Security Policy: no remote resources and no network from the page.

## 🛠️ Build

```sh
cd editors/vscode
npm ci
npm run compile          # TypeScript to out/, and the Studio page bundle
npm run test:unit        # pure logic, no VS Code needed
```

`npm run test:vscode` starts VS Code and runs its suites. With `VECTOR_TEST_PROJECT=/path/to/project` it also drives the commands against that project. It needs a desktop: a bare WSL lacks the GUI libraries. To try the extension, open `editors/vscode` in VS Code and press F5.
