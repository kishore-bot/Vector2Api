# 🧩 Vector2API for VS Code

![Version](https://img.shields.io/badge/version-0.1.0-blue)
![Status](https://img.shields.io/badge/status-alpha-orange)
![VS Code](https://img.shields.io/badge/VS%20Code-extension-007ACC?logo=visualstudiocode&logoColor=white)
![Node](https://img.shields.io/badge/node-TypeScript%205.9-3178C6?logo=typescript&logoColor=white)

An extension for Vector2API projects (folders with `vector.toml`). It runs and debugs the app, shows every operation, opens the code, reports problems, and calls the API from **Vector Studio**, our own API screen. Nothing leaves the machine.

The extension holds no framework logic. It runs the `vector` CLI and reads its JSON, so the extension and the framework cannot disagree.

> [!WARNING]
> **Status: 0.1.0.** Compiles and its 50 unit tests pass (WSL, Node 26, TypeScript 5.9). Not yet run in VS Code (`test:vscode`). Not published to any marketplace.

> [!TIP]
> Full developer docs for the framework behind this extension: [`docs/dev/vscode.md`](../../docs/dev/vscode.md).

## ✨ What it does

| Feature | How |
| --- | --- |
| Detect a project | Activates when the workspace has `vector.toml` at its top. |
| Run | **Vector2API: Run app** starts `vector dev app.py` in a terminal. |
| Debug | **Vector2API: Debug app** adds a `debugpy` launch configuration to `.vscode/launch.json` and starts it. |
| Operations view | Units, then operations with method, path and access. Click one to go to its code. |
| Go to code | `vector explain app.py --json` gives the file and line of each method. |
| Explain hover | Hover on an operation's decorator or method line: access, transaction, middleware, cache, MCP, rules, injected values. |
| Problems | **Vector2API: Check** runs `vector check app.py --json`. It also runs on save of a Python file (setting `vector2api.checkOnSave`). |
| Tests | A Test view item runs the project's `vector test`. Pass or fail comes from its exit code. |
| Generators | **Vector2API: New unit** runs `vector g unit <name>`. |
| Secrets | **Vector2API: Secrets** lists stored names, sets or removes one. Values are typed into a hidden box and sent on standard input. They are never shown or put in an argument list. |
| Export | **Vector2API: Export** runs `vector export` for OpenAPI, Postman or Bruno. |
| Copy as curl | From an operation in the view. Path placeholders stay as `{name}`. |
| Vector Studio | Three panes: operations, request builder, response. See below. |

## 🖥️ Vector Studio

Open with **Vector2API: Open Vector Studio**, or **Call in Vector Studio** on an operation.

- **Left:** search (Ctrl+K), the operations, saved requests in `.vector/requests/`, scenarios in `.vector/scenarios/`, and the last 20 calls.
- **Middle:** one work area with six views: **Request** ("Call as" identity, one field per path and query value, a JSON body, Send with Ctrl+Enter, Save), **Scenario**, **API diff**, **Errors**, **MCP** and **Load test**.
- **Right:** status and time, then tabs for Body, Timing, SQL, Events, Jobs, Trace and Stream.

Rules:

- **Call as** takes a name from the setting `vector2api.studio.identities`. Each token is stored with **Store a token for a Studio identity** in VS Code's secret storage. It is passed to the CLI as the `VECTOR_TOKEN` environment variable, never on the command line, and never sent to the page.
- Saved requests are plain JSON in `.vector/requests/<name>.json`. They hold no token. Commit them with the code.
- A call to a host that is not this computer asks for a confirm first.
- The page uses a strict Content Security Policy. It loads no remote scripts, and it builds all text with `textContent`.
- Colors come from the VS Code theme, so light and dark themes both work.

### Views and what they use

| View | What it does | Comes from |
| --- | --- | --- |
| Scenario | Saved requests in order. Each step has checks (`status = 201`, `exists = id`, `total = 12`, `under = 50`) and captures (`orderId = id`). Later steps use `{{orderId}}`. A failing step stops the run. Saved in `.vector/scenarios/` | Saved requests; `vector call --json` |
| API diff | Compares the app now with a snapshot: the saved `.vector/api-snapshot.json`, or the same file at a git ref (for example `HEAD~1`). Breaking changes come first | `vector explain --json` |
| Errors | The framework's error codes with their HTTP status and meaning | `vector explain --json` (`error_codes`) |
| MCP | Which operations are exposed to agents, and which are not (`mcp=False`) | `vector explain --json` |
| Load test | N calls (1 to 1,000) of the selected operation. Errors, p50, p95 and max | `vector call --load N --json` |
| SQL, Events, Jobs, Trace, Timing | Shown for the last call of its route, from the local Pulse records | `vector pulse --route PATH` |
| Stream | **Start live stream** reads the items of a streaming operation as they arrive, over https. Stops at the server's end, on Stop, after 500 items or 60 seconds. Also shows the items of a finished call | Node https (`src/studio/live.ts`); needs `[server] http_tcp = true` |

### 🚧 Not in this version

> [!NOTE]
> The points below are known limits of 0.1.0, listed so nobody is surprised.

- **Live streams** need `[server] http_tcp = true` in `vector.toml`, because they read over https. The app's HTTP/3 calls (Send, scenarios, load test) still go through the CLI and wait for the answer. A send of a stream waits until the stream ends.
- **Live stream certificate:** the project's `.vector/cert.pem` for this computer, or `vector2api.studio.caFile`.
- **Transports other than HTTP/3** are shown but disabled.
- **SQL** shows the time of each database call, not the SQL text. Pulse keeps no SQL text.
- **Error codes** are the framework's list. The codes an operation can send are not known per operation.
- **Timing** adds the Pulse span times per kind. Spans can nest, so the rows can add up to more than the server time.
- **Quick fixes** in the Problems panel, **right-click generators** on folders, and **Studio in the browser** are not built.
- The status of a declared but unset secret is not shown.

## 📋 Requirements

- A project `.venv` with the `vector` CLI installed (the extension looks in `.venv/bin/vector` or `.venv\Scripts\vector.exe`). Or set `vector2api.cliPath`.
- For debugging, `debugpy` in the same `.venv`. The extension never installs anything.
- Node.js and npm, to build the extension (see below).

## 🎛️ Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `vector2api.cliPath` | empty | Path to the `vector` command. |
| `vector2api.studio.url` | `https://localhost:8443` | Base URL of the running app. |
| `vector2api.studio.caFile` | empty | PEM certificate to trust. Empty uses the project's dev certificate. |
| `vector2api.studio.identities` | `[]` | Identities for "Call as": `name`, `tenant`, `role`. No tokens here. |
| `vector2api.requestTimeoutSeconds` | `10` | Seconds to wait for one call. |
| `vector2api.checkOnSave` | `true` | Run `vector check` after saving a Python file. |

## 🧾 The CLI JSON this extension reads

Each object has `"version": 1`. The extension refuses a version it does not know.

| Command | Output |
| --- | --- |
| `vector explain app.py --json` | Units with their source, and every operation with route, access, rules, injected values, parameters and the source of its method. Added in this phase. |
| `vector explain app.py Orders.place --json` | One operation, with `version`. |
| `vector check app.py --json` | `ok` and findings with `file`, `line`, `message`, `level`. Added in this phase. |
| `vector explain app.py --json` also has `error_codes`: the framework's codes with `status` and `meaning`. |
| `vector call Orders.place name=value --json` | `status`, `elapsed_ms`, `body`. Added in this phase. |
| `vector call Orders.place name=value --load N --json` | `load`: `count`, `errors`, `p50_ms`, `p95_ms`, `max_ms`. |
| `vector pulse --limit N` | Recent execution records as a JSON array. `--route PATH` keeps one route. |

## 🛠️ Build, test and try it

> [!NOTE]
> Checked in WSL Arch (`npm install`, `npm run compile`, `npm run test:unit` all pass). `npm run test:vscode` has not been run yet.

```sh
cd editors/vscode
npm install
npm run compile          # TypeScript to out/
npm run test:unit        # pure logic, plain mocha, no VS Code needed
npm run test:vscode      # starts VS Code and runs the suites in out/test/suite
```

To try it: open `editors/vscode` in VS Code and press F5. In the Extension Development Host, open a Vector2API project.

The Python tests for the new JSON are in `tests/test_cli_json.py`. Run them with the project's usual `pytest tests` step.

Packaging (a `.vsix`) and publishing are not set up. The project's rules say publish only when the owner asks.

## 📁 Files

- `src/extension.ts`: entry point, commands and events.
- `src/core/`: pure logic (argument building, JSON parsing, saved requests, finding an operation by line). No `vscode` import, so it is unit tested.
- `src/cli.ts`: runs the CLI with no shell, a timeout and bounded output.
- `src/state.ts`, `src/tree.ts`, `src/hover.ts`, `src/problems.ts`, `src/tests.ts`, `src/commands.ts`: the features above.
- `src/studio/`: the Studio host (`panel.ts`), its page (`html.ts`) and the message types (`protocol.ts`).
- `src/webview/studio.ts`: the Studio page script. Type-checked by `tsconfig.webview.json` and bundled by esbuild into `out/webview/studio.js` (`npm run compile`).
- `media/studio.css`: the Studio styles. `media/icon.svg`: the activity bar icon.
- `src/core/scenario.ts`, `diff.ts`, `pulse.ts`, `sse.ts`: the pure logic of the Studio views (unit tested).
- `src/studio/live.ts`: the live stream reader (Node https, one stream at a time).
- `src/test/`: the unit suites (`suite/core.test.ts`, `suite/studio.test.ts`) and the VS Code test runner.
