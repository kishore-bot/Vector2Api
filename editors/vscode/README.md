# 🧩 Vector2API for VS Code

![Version](https://img.shields.io/badge/version-0.1.0-blue)
![Status](https://img.shields.io/badge/status-alpha-orange)
![VS Code](https://img.shields.io/badge/VS%20Code-extension-007ACC?logo=visualstudiocode&logoColor=white)
![Node](https://img.shields.io/badge/node-TypeScript%205.9-3178C6?logo=typescript&logoColor=white)

An extension for Vector2API projects (folders with `vector.toml`). It runs and debugs the app, shows every route, opens the code, reports problems, and calls the API from **Vector Studio**, our own API screen. Vector Studio replaces the classic Swagger-style docs page inside the editor. Nothing leaves the machine.

The extension holds no framework logic. It runs the `vector` CLI and reads its JSON, so the extension and the framework cannot disagree.

> [!WARNING]
> **Status: 0.1.0.** On 23 Dec 2026: 87 unit tests pass (WSL, Node 26, TypeScript 5.9), and `test:vscode` passes 99 tests in VS Code 1.151 on Windows. 10 of them drive the commands against a real project made with `vector new`. See [What was checked](#-what-was-checked). Not published to any marketplace.

> [!TIP]
> Full developer docs for the framework behind this extension: [`docs/dev/vscode.md`](../../docs/dev/vscode.md).

## ✨ What it does

| Feature | How |
| --- | --- |
| Detect a project | Activates when the workspace has `vector.toml` at its top. |
| Run | **Vector2API: Run app** starts `vector dev app.py` in a terminal. |
| Debug | **Vector2API: Debug app** adds a `debugpy` launch configuration through VS Code's settings (comments in `launch.json` stay), and starts it. With the project's `.venv` it runs `python -m vector2.cli.main dev app.py`, which works on every system. |
| Operations view | Units, then routes with method, path and access. Routes that run in Rust have a ⚡ icon and "Rust". Click one to go to its code. |
| Go to code | The file and line from `vector explain app.py --json`. A declared route (`one = query(Order).get()`) has no method, so the extension finds its line in the unit's class. |
| Explain hover | Hover on an operation's decorator, method or declared line: access, transaction, middleware, cache, MCP, rules, injected values, and whether it runs in Rust. |
| Problems | **Vector2API: Check** runs `vector check app.py --json`. It also runs on save of a Python file (setting `vector2api.checkOnSave`). |
| Tests | A Test view item runs the project's `vector test`. Pass or fail comes from its exit code. |
| Generators | **Vector2API: New unit** runs `vector g unit <name>`. |
| Secrets | **Vector2API: Secrets** lists stored names, sets or removes one. Values are typed into a hidden box and sent on standard input. They are never shown or put in an argument list. |
| Export | **Vector2API: Export** runs `vector export` for OpenAPI, Postman or Bruno into `docs/`, and offers to open the file. |
| Copy as curl | From a route in the view, or with the values of the request in Studio. The token is `$VECTOR_TOKEN` from your shell, never the token itself. |
| Vector Studio | Route explorer, request panel and answer. See below. |

## 🖥️ Vector Studio

Open with **Vector2API: Open Vector Studio** (also the button on the Operations view), or **Call in Vector Studio** on a route.

**Left: route explorer.**

- Routes grouped by unit, in the app's order. A unit folds open and shut.
- Search (Ctrl+K) matches name, unit, method, path and tags. Every word must match: `items post`, `rust`, `python`, `stream`, `public`, `mcp`.
- Each route shows its method, path, name and a **Rust** or **Py** mark. Rust means a declared route that the engine answers without Python: `query(Model).page(n)`, `.get()`, `.create()`, `.update()`, `.delete()`. Hover the mark for the reason.
- **Check with vector build --native** runs `vector build app.py --native --flavor dev` into a temporary file, so your own `.vector/native/app.manifest` stays as it is. Its reasons then show on each route, with the other parts that need Python (jobs, hooks, protocols). An existing manifest is read when Studio opens.
- History (the last 30 calls, kept in memory), saved requests in `.vector/requests/` and scenarios in `.vector/scenarios/`.

**Middle: request panel.**

- The route's name with marks: access, Rust or Python, declared kind (`declared · update`), stream, MCP. **Go to code** and **Copy curl**.
- The address line shows the full URL as it will be sent, with the values filled in.
- **Call as** an identity, and the transport (HTTP/3 now).
- Parameters: one row per path and query value, with its type from OpenAPI (for example `integer 1..20`).
- JSON body: its shape in one line (`{ number?: string ≤ 20, qty?: integer 0..100, version: integer }`) and a body to start from. A body starts with the **required fields** only, so an update does not overwrite fields by accident. **All fields** fills every field. **Format** tidies the JSON. A body you typed is never replaced.
- The shapes come from the live `/openapi.json` of the running app when it answers over https and matches the code (80% of the routes), else from `vector export openapi` into a temporary folder. The line under the panel says which.
- Send with Ctrl+Enter. Save the request with a name.
- Five more views: **Scenario**, **API diff**, **Errors**, **MCP** and **Load test** (see the table below).

**Right: answer.** Status with its meaning (`409 Conflict`), time and size, then tabs: Body (colored JSON, Copy body), Headers, Timing, SQL, Events, Jobs, Trace and Stream. The answer shows at once; the Pulse tabs fill in when Pulse has the record.

**Keyboard.** Ctrl+K searches. Arrow down goes from the search to the routes. In the routes: up and down, Home and End, left and right fold a unit, Enter opens a route. Enter in the search opens the first match, Escape clears it. Arrow keys move along the view and answer tabs. Ctrl+Enter sends.

Rules:

- **Call as** takes a name from the setting `vector2api.studio.identities`. Each token is stored with **Store a token for a Studio identity** in VS Code's secret storage; a new name is added to the setting so Studio lists it. The token goes to the CLI as the `VECTOR_TOKEN` environment variable, never on the command line, and never to the page.
- Saved requests are plain JSON in `.vector/requests/<name>.json`. They hold no token. A project made by `vector new` ignores `.vector/` in Git; Studio tells you when it does, and how to commit the requests anyway (`.vector/*` and `!.vector/requests/` in `.gitignore`).
- A call to a host that is not this computer asks for a confirm first.
- The page has a strict Content Security Policy: no remote resources, scripts only by nonce, no inline styles, no network from the page (`connect-src 'none'`). It builds all text with `textContent`.
- Colors come only from VS Code theme variables, so light, dark and high contrast themes work.

### Views and what they use

| View | What it does | Comes from |
| --- | --- | --- |
| Request | The panel above | `vector explain --json`, OpenAPI, `vector call --json` |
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

- **Live `/openapi.json`** is read over https, so it needs `[server] http_tcp = true`. The route itself is being added on another branch; until then Studio uses `vector export openapi`. The live path has only unit tests so far.
- **Live streams** need `[server] http_tcp = true` too. The app's HTTP/3 calls (Send, scenarios, load test) go through the CLI and wait for the answer. A send of a stream waits until the stream ends.
- **Live stream certificate:** the project's `.vector/cert.pem` for this computer, or `vector2api.studio.caFile`.
- **Transports other than HTTP/3** are shown but disabled.
- **SQL** shows the time of each database call, not the SQL text. Pulse keeps no SQL text.
- **Error codes** are the framework's list. The codes an operation can send are not known per operation.
- **Timing** adds the Pulse span times per kind. Spans can nest, so the rows can add up to more than the server time.
- **History** lives in memory and is gone when Studio closes.
- **Quick fixes** in the Problems panel, **right-click generators** on folders, and **Studio in the browser** are not built.
- **Secrets** has no "init" step: run `vector secrets init --flavor dev` once first.
- The status of a declared but unset secret is not shown.

## 📋 Requirements

- A project `.venv` with the `vector` CLI installed (the extension looks in `.venv/bin/vector` or `.venv\Scripts\vector.exe`). Or set `vector2api.cliPath`.
- For debugging, `debugpy` in the same `.venv` and the Python Debugger extension (`ms-python.debugpy`). Without that extension the command adds the configuration and says what is missing. The extension never installs anything.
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

Each object has `"version": 1`. The extension refuses a version it does not know. New fields are optional, so an older CLI still works with less detail.

| Command | Output |
| --- | --- |
| `vector explain app.py --json` | Units with their source, and every operation with route, access, rules, injected values, parameters, the source of its method (`null` for a declared route), `native_page` and `native_row`. Also `error_codes`: the framework's codes with `status` and `meaning`. |
| `vector explain app.py Orders.place --json` | One operation, with `version`. |
| `vector check app.py --json` | `ok` and findings with `file`, `line`, `message`, `level`. |
| `vector call Orders.place name=value --json` | `status`, `elapsed_ms`, `headers` (name and value pairs in order) and `body`. |
| `vector call Orders.place name=value --load N --json` | `load`: `count`, `errors`, `p50_ms`, `p95_ms`, `max_ms`. |
| `vector export openapi app.py --output FILE` | The OpenAPI document that gives the parameter types and body shapes. |
| `vector build app.py --native --flavor dev --output FILE` | The manifest: one header line, then JSON with `routes` (with `page`, `row` and `reason`) and `missing`. |
| `vector pulse --limit N` | Recent execution records as a JSON array. `--route PATH` keeps one route. |

## 🛠️ Build, test and try it

```sh
cd editors/vscode
npm ci
npm run compile          # TypeScript to out/, and the Studio page bundle
npm run test:unit        # pure logic, plain mocha, no VS Code needed
npm run test:vscode      # downloads VS Code, starts it and runs every suite in out/test/suite
VECTOR_TEST_PROJECT=/path/to/project npm run test:vscode   # also drives the commands against that project
```

`test:vscode` needs the libraries of a desktop VS Code (GTK, NSS and others). A bare WSL Arch has none of them, so there it fails with `libnspr4.so: cannot open shared object file`; run it on a desktop.

To try it: open `editors/vscode` in VS Code and press F5. In the Extension Development Host, open a Vector2API project.

The Python tests for the JSON are in `tests/test_cli_json.py`. Run them with the project's usual `pytest tests` step.

Packaging (a `.vsix`) and publishing are not set up. The project's rules say publish only when the owner asks.

### 🔎 What was checked

On 23 Dec 2026, against a project made with `vector new vscapp`, plus an `Items` unit with a `Model` and five declared routes (`page`, `get`, `create`, `update`, `delete`) and one `@command`, on a real PostgreSQL:

| Check | How | Result |
| --- | --- | --- |
| Unit tests | `npm run test:unit` (WSL, Node 26) | 87 passing |
| VS Code tests | VS Code 1.151 test host on Windows, the project as workspace, the real CLI | 99 passing: activation, every command registered, Studio opens once, the Operations view lists the declared routes with Rust, Go to code for a declared route and for a method, the hover, Copy as curl, Check (no problems), Debug adds one launch configuration, Call in Vector Studio |
| Every CLI form the extension runs | the same arguments, by hand | `explain`, `check`, `export openapi --output`, `build --native --output`, `call` (create, get, update with version and a 409 on a stale one, page, command, delete, then 404), `secrets list`, `set` on standard input, `remove`, `pulse` |
| Studio page | the real page and bundle in headless Edge with a stub host and real data, in dark, light and high contrast theme colors | renders; no CSP violation; no script error; Headers and Copy curl work |

Not checked for real: the Studio page inside VS Code's own webview (its tests cannot see a webview), a live `/openapi.json` (no such route on this branch yet), live streams, starting the debugger (`ms-python.debugpy` was not installed in the test host), and Run in a terminal.

## 📁 Files

- `src/extension.ts`: entry point, commands and events.
- `src/core/`: pure logic, no `vscode` import, so it is unit tested: arguments and curl (`args.ts`), JSON parsing, saved requests, finding an operation or a declared route by line (`locate.ts`), OpenAPI shapes and sample bodies (`openapi.ts`), Rust or Python (`native.ts`), the route explorer (`explorer.ts`), the JSON view (`jsonview.ts`), the debug configuration (`launch.ts`).
- `src/cli.ts`: runs the CLI with no shell, a timeout and bounded output.
- `src/state.ts`, `src/tree.ts`, `src/hover.ts`, `src/problems.ts`, `src/tests.ts`, `src/commands.ts`: the features above.
- `src/studio/`: the Studio host (`panel.ts`), its page (`html.ts`), the message types (`protocol.ts`), the live stream reader (`live.ts`) and the small https JSON reader (`fetch.ts`).
- `src/webview/studio.ts`: the Studio page script. Type-checked by `tsconfig.webview.json` and bundled by esbuild into `out/webview/studio.js` (`npm run compile`).
- `media/studio.css`: the Studio styles. `media/icon.svg`: the activity bar icon.
- `src/core/scenario.ts`, `diff.ts`, `pulse.ts`, `sse.ts`: the pure logic of the Studio views.
- `src/test/`: the unit suites (`suite/core.test.ts`, `suite/studio.test.ts`, `suite/features.test.ts`), the VS Code suite (`suite/extension.test.ts`) and the runner.
