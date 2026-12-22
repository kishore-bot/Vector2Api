# Vector2API for VS Code

An extension for Vector2API projects (folders with `vector.toml`). It runs and debugs the app, shows every operation, opens the code, reports problems, and calls the API from **Vector Studio**, our own API screen. Nothing leaves the machine.

The extension holds no framework logic. It runs the `vector` CLI and reads its JSON, so the extension and the framework cannot disagree.

Status: **0.1.0, not built or tested yet.** Not published to any marketplace.

## What it does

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

## Vector Studio

Open with **Vector2API: Open Vector Studio**, or **Call in Vector Studio** on an operation.

- **Left:** search (Ctrl+K), the operations, saved requests in `.vector/requests/`, and the last 20 calls.
- **Middle:** "Call as" identity, transport, one field per path and query value, a JSON body, Send (Ctrl+Enter) and Save.
- **Right:** status and time, then tabs for Body, Timing, SQL, Events, Jobs and Trace.

Rules:

- **Call as** takes a name from the setting `vector2api.studio.identities`. Each token is stored with **Store a token for a Studio identity** in VS Code's secret storage. It is passed to the CLI as the `VECTOR_TOKEN` environment variable, never on the command line, and never sent to the page.
- Saved requests are plain JSON in `.vector/requests/<name>.json`. They hold no token. Commit them with the code.
- A call to a host that is not this computer asks for a confirm first.
- The page uses a strict Content Security Policy. It loads no remote scripts, and it builds all text with `textContent`.
- Colors come from the VS Code theme, so light and dark themes both work.

### Not in this version

- **SQL, Events, Jobs and Trace tabs** show a note only. The CLI call returns the status, the time and the body. These tabs need the local Pulse stream, which is not built yet.
- **Transports other than HTTP/3** are shown but disabled. The CLI calls over HTTP/3 only.
- **Live streams, scenarios, API diff, error-code view and the MCP view** are not built.
- **Timing** shows the call time measured by the CLI. It does not split database and Python time.
- **Send 1,000 calls** (p50 and p95) is not built.
- **Quick fixes** in the Problems panel are not built.
- **Right-click generators** on folders are not built. Use the command palette.
- The status of a declared but unset secret is not shown. The list shows only the names that are stored.

## Requirements

- A project `.venv` with the `vector` CLI installed (the extension looks in `.venv/bin/vector` or `.venv\Scripts\vector.exe`). Or set `vector2api.cliPath`.
- For debugging, `debugpy` in the same `.venv`. The extension never installs anything.
- Node.js and npm, to build the extension (see below).

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `vector2api.cliPath` | empty | Path to the `vector` command. |
| `vector2api.studio.url` | `https://localhost:8443` | Base URL of the running app. |
| `vector2api.studio.caFile` | empty | PEM certificate to trust. Empty uses the project's dev certificate. |
| `vector2api.studio.identities` | `[]` | Identities for "Call as": `name`, `tenant`, `role`. No tokens here. |
| `vector2api.requestTimeoutSeconds` | `10` | Seconds to wait for one call. |
| `vector2api.checkOnSave` | `true` | Run `vector check` after saving a Python file. |

## The CLI JSON this extension reads

Each object has `"version": 1`. The extension refuses a version it does not know.

| Command | Output |
| --- | --- |
| `vector explain app.py --json` | Units with their source, and every operation with route, access, rules, injected values, parameters and the source of its method. Added in this phase. |
| `vector explain app.py Orders.place --json` | One operation, with `version`. |
| `vector check app.py --json` | `ok` and findings with `file`, `line`, `message`, `level`. Added in this phase. |
| `vector call Orders.place name=value --json` | `status`, `elapsed_ms`, `body`. Added in this phase. |
| `vector pulse --limit N` | Recent execution records as a JSON array (already there). |

## Build, test and try it

Nothing here has been run yet. The steps are for later, in a shell where you may install packages.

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

## Files

- `src/extension.ts`: entry point, commands and events.
- `src/core/`: pure logic (argument building, JSON parsing, saved requests, finding an operation by line). No `vscode` import, so it is unit tested.
- `src/cli.ts`: runs the CLI with no shell, a timeout and bounded output.
- `src/state.ts`, `src/tree.ts`, `src/hover.ts`, `src/problems.ts`, `src/tests.ts`, `src/commands.ts`: the features above.
- `src/studio/`: the Studio host (`panel.ts`), its page (`html.ts`) and the message types (`protocol.ts`).
- `src/webview/studio.ts`: the Studio page script. Compiled to `out/webview/studio.js`.
- `media/studio.css`: the Studio styles. `media/icon.svg`: the activity bar icon.
- `src/test/`: the unit suite and the VS Code test runner.
