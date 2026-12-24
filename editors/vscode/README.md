<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="media/logo-dark.png">
    <img src="media/logo.png" alt="Vector2API" width="360">
  </picture>
</p>

# 🧩 Vector2API for VS Code

![Version](https://img.shields.io/badge/version-0.1.0-blue)
![Status](https://img.shields.io/badge/status-alpha-orange)
![VS Code](https://img.shields.io/badge/VS%20Code-extension-007ACC?logo=visualstudiocode&logoColor=white)
![Node](https://img.shields.io/badge/node-TypeScript%205.9-3178C6?logo=typescript&logoColor=white)

An extension for Vector2API projects (folders with `vector.toml`). It runs and debugs the app, shows every route, opens the code, reports problems, and calls the API from **Vector Studio**, our own API screen. Vector Studio replaces the classic Swagger-style docs page inside the editor. Nothing leaves the machine.

The extension holds no framework logic. It runs the `vector` CLI and reads its JSON, so the extension and the framework cannot disagree.

> [!WARNING]
> **Status: 0.1.0.** On 23 Dec 2026: 123 unit tests pass (WSL, Node 26, TypeScript 5.9), and `test:vscode` passes 128 tests in VS Code 1.151 on Windows with a fake project (the 10 tests against a real project were skipped in that run). See [What was checked](#-what-was-checked). Not published to any marketplace.

> [!TIP]
> Full developer docs for the framework behind this extension: [`docs/dev/vscode.md`](../../docs/dev/vscode.md).

## ✨ What it does

| Feature | How |
| --- | --- |
| Detect a project | Activates when the workspace has `vector.toml` at its top. |
| Run | **Vector2API: Run app with live logs** starts `vector dev app.py` as a process the extension owns. Its output shows in Studio's **Logs** view and in a terminal named "Vector2API server" (Ctrl+C there stops it). **Stop app** and **Restart app** too. On Windows it runs `vector run app.py --flavor dev`, because `vector dev` hands a socket to its child process (`pass_fds`), which Python does not support on Windows; there is no reload there. **Run app in a plain terminal** keeps the old way. |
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

Open with **Vector2API: Open Vector Studio** (also the button on the Operations view), or **Call in Vector Studio** on a route. **Show live logs in Vector Studio** opens it at the Logs view; so does the status bar item of the running app.

**Top: header and live strip.**

- The Vector2API logo, the app's name from `vector.toml`, the flavor, and the server: a colored dot (running, starting, reloading, failed, stopped), its address from its own `ready` line, the protocol (`HTTP/3`, plus `HTTPS/TCP` with `[server] http_tcp = true`) and where the extension runs (Windows, Linux, `WSL (archlinux)`).
- Quick actions: **Run**, **Stop**, **Restart**, **Check** (`vector check`, into the Problems panel), **Build native** (`vector build app.py --native`, which writes `.vector/native/app.manifest`; its output goes into the logs), **Logs** and **Search**.
- The strip: requests per second, p99, error rate, requests in flight, workers, and a sparkline of the last minute. See [Where the live data comes from](#-where-the-live-data-comes-from).
- When the app answers on another address than `vector2api.studio.url`, the strip says so, because Send uses the setting.

**Setup card.** When the `vector` CLI cannot start, Studio shows a card instead of a plain warning, with buttons: **Pick vector CLI…** (sets `vector2api.cliPath`), **Create .venv** (it does not install from PyPI yet: you choose a wheel file or a checkout folder and pick it, and after a confirm one Python process, `python3.15` when it is on the PATH, makes `.venv` and runs `pip install` of it, in a terminal you can see that stays open on an error; Studio reloads when `.venv/bin/vector` appears), and **Open settings**. A project inside WSL opened from Windows (a `\\wsl.localhost\…` folder, or a `.venv` with only `bin/vector`) gets **Reopen in WSL** instead, until a `vector2api.cliPath` that works is set. Inside a WSL remote the extension runs on Linux and finds `.venv/bin/vector`. When the app does not load, the card says why, with **Reload** and **Show output** (the whole error of `vector explain`, in the Vector2API output channel).

**Left: route explorer.**

- Routes grouped by unit, in the app's order. A unit folds open and shut.
- The filter box matches name, unit, method, path, tags and the models a route uses. Every word must match: `items post`, `rust`, `python`, `stream`, `public`, `mcp`, `Item`.
- Each route shows its method in its own color (GET green, POST blue, PUT and PATCH orange, DELETE red, QUERY purple), path, name and a **Rust** or **Python** badge. Rust means a declared route that the engine answers without Python: `query(Model).page(n)`, `.get()`, `.create()`, `.update()`, `.delete()`. Hover the mark for the reason.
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
- Six more views: **Scenario**, **API diff**, **Errors**, **MCP**, **Load test** and **Logs** (see the table and the Logs section below).

**Right: answer.** Status with its meaning (`409 Conflict`), colored by class (2xx green, 3xx blue, 4xx orange, 5xx red), time and size, then tabs: Body (colored JSON, Copy body), Headers, Timing (bars colored by span kind: endpoint, native, database, cache, outside calls, serialization), SQL, Events, Jobs, Trace and Stream. The answer shows at once; the Pulse tabs fill in when Pulse has the record.

**Logs view.** The output of the app the extension runs, and one line per request from Pulse:

- Level colors (error, warn, info, debug) with a count each; a click on a level shows or hides it. Python tracebacks are errors to their last line. Standard error without a level word is a warning.
- Filter by unit or route, and search plain text (any case) or a regular expression (`.*`), with the matches marked. A bad expression says why and matches nothing.
- **Follow** keeps the newest line in view; scrolling up pauses it. **Copy** copies the shown lines, **Clear** empties them, **Full width** hides the routes and the answer.
- A request line shows its status, its method when only one operation has that route, its time, and **trace ›**, which opens its Pulse record in the answer's Trace tab (and the route, when it is known).
- Studio and the host keep the newest 5,000 lines, so memory stays bounded. Reopening Studio shows them again.

**Search everywhere (Ctrl+K).** One box for routes, units, models (the OpenAPI component schemas, with the routes that use them), history, saved requests, scenarios, log lines and actions (Run, Stop, Check, Build native, the views, errors only, full-width logs). Start with `>` for actions only. Up and down move, Enter opens, Escape closes. The keybinding works while Studio has the focus, also where VS Code uses Ctrl+K for its own chords.

**Keyboard.** Ctrl+K searches everything. Arrow down goes from the route filter to the routes. In the routes: up and down, Home and End, left and right fold a unit, Enter opens a route. Enter in the search opens the first match, Escape clears it. Arrow keys move along the view and answer tabs. Ctrl+Enter sends.

Rules:

- **Call as** takes a name from the setting `vector2api.studio.identities`. Each token is stored with **Store a token for a Studio identity** in VS Code's secret storage; a new name is added to the setting so Studio lists it. The token goes to the CLI as the `VECTOR_TOKEN` environment variable, never on the command line, and never to the page.
- Saved requests are plain JSON in `.vector/requests/<name>.json`. They hold no token. A project made by `vector new` ignores `.vector/` in Git; Studio tells you when it does, and how to commit the requests anyway (`.vector/*` and `!.vector/requests/` in `.gitignore`).
- A call to a host that is not this computer asks for a confirm first.
- The page has a strict Content Security Policy: no remote resources, scripts only by nonce, no inline styles, no network from the page (`connect-src 'none'`). It builds all text with `textContent`.
- Colors come from VS Code theme variables (`--vscode-charts-*`, `--vscode-terminal-ansi*`), plus the two brand blues of the logo. Colored text is the theme color mixed toward the theme's own foreground, which raises its contrast on light and dark backgrounds; high contrast themes use their plain colors and borders. The colored texts of the header, strip, routes, answer, logs and search were measured at 4.5:1 or more against their background in the default dark, light, high contrast dark and high contrast light colors, and checked to be really colored, not the plain foreground (see What was checked). In high contrast themes, 4xx, warnings and PATCH use the theme's warning color, because `charts.orange` is a blue there.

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
| Logs | The app's output and one line per request; see above | The process of Run; `vector pulse --follow` |
| Stream | **Start live stream** reads the items of a streaming operation as they arrive, over https. Stops at the server's end, on Stop, after 500 items or 60 seconds. Also shows the items of a finished call | Node https (`src/studio/live.ts`); needs `[server] http_tcp = true` |

### 📡 Where the live data comes from

| What | Source |
| --- | --- |
| Log lines of the app | Standard output and error of the process Run starts (`PYTHONUNBUFFERED=1`, so `print()` shows at once). A server you start yourself in another terminal has no log lines here. |
| Server state and address | The lines `vector dev` prints: `ready  https://localhost:8443 in 0.5 s`, `change …`, `Nothing is running. Waiting for a change`, `stopped`. `vector run` prints `listening on …`. |
| One line per request | `vector pulse --follow`: one JSON line a second with the new Pulse records. It runs while Studio is open or the app runs, also for a server started elsewhere. |
| req/s, in flight, workers | The live worker samples of the same feed. |
| Error rate | Failed requests (5xx, or not completed) in the last minute, over the requests the workers served then, counted worker by worker (a reload's new workers start from 0). Pulse always keeps a failed request, so this holds with any sampling, as long as the feed reads them all. When more came than the store keeps (`[pulse] retention`, 2048 by default), or a worker's ring dropped some before they were saved, the feed sees a gap in the record numbers, and the strip says so for the rest of the minute. |
| p99 | The kept records of the last minute. Shown only when they cover nearly all served requests (`[pulse] sample_every = 1`); otherwise the strip shows `–` and says why. |
| Platform | Pulse keeps its records on Linux only. In a Windows window (not WSL) there are log lines, but no request lines and no numbers. A project `.venv` made before `vector pulse --follow` existed says so once: update Vector2API in it. |

Pulse is off by default. When it is off, the strip offers **Turn on Pulse for dev**, which adds this to `vector.toml` after a confirm (only the dev flavor changes, and `vector dev` reloads by itself):

```toml
[flavors.dev.pulse]
enabled = true
sample_every = 1
```

### 🚧 Not in this version

> [!NOTE]
> The points below are known limits of 0.1.0, listed so nobody is surprised.

- **Live `/openapi.json`** is read over https, so it needs `[server] http_tcp = true`. The route itself is being added on another branch; until then Studio uses `vector export openapi`. The live path has only unit tests so far.
- **Live streams** need `[server] http_tcp = true` too. The app's HTTP/3 calls (Send, scenarios, load test) go through the CLI and wait for the answer. A send of a stream waits until the stream ends.
- **Live stream certificate:** the project's `.vector/cert.pem` for this computer, or `vector2api.studio.caFile`.
- **Transports other than HTTP/3** are shown but disabled.
- **Live logs need Linux for the request lines.** Pulse keeps its records on Linux only, so on Windows the Logs view has the app's output but no request lines and no strip numbers. Open the project in WSL for those.
- **Run on Windows** is `vector run --flavor dev`: no reload after a change.
- **A request line has no method** when two operations share its route (`GET|PATCH|DELETE /items/{id}`): Pulse keeps no method. Its trace opens, and says which operations it could be.
- **Request records** behind **trace ›** are kept for the newest 500 requests.
- **Pulse records have no time of their own.** A request line shows when it arrived, up to a second after the request. The records kept before Studio opened are not shown.
- **Typing into the server terminal** goes to the app's standard input (for `breakpoint()`), but it is a pipe, not a real terminal. Use **Debug app** or **Run app in a plain terminal** for real debugging.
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
| `vector pulse --follow` | One JSON line a second: `version`, `live` (worker samples), `records` (only the new ones), `notice`. For the live logs and the strip. An older CLI without it gets a note to update. |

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
| Unit tests | `npm run test:unit` (WSL, Node 26) | 123 passing: logs, levels, filters, search, server states, live strip (a reload's new workers, a stop between workers, a missed heartbeat, missed records), search everywhere, setup card, and the owned processes with real child processes (the Pulse feed starts again on another CLI) |
| Live logs against the real CLI | the extension's process code (`out/core/process.js`) on a fresh `vector new` project in WSL, `[flavors.dev.pulse]` on (run twice, the second time after the fixes below) | `vector dev --port 0` reached running, 5 calls gave 5 request lines with method and operation, strip p99 and error rate 0; an edit reloaded it; a broken edit gave a traceback (all error lines) and "the version before it still serves"; the fix ran again; Stop ended it in 67 ms with no process left |
| Run in a WSL window | VS Code 1.151 on Windows, its own user data folder, `--remote wsl+archlinux`, a fresh `vector new shop` with Pulse on and port 9643, the real CLI; a temporary test (not in the repository) | the extension ran on Linux in the WSL remote, `vector explain` listed Hello.greet, Run reached running at `https://localhost:9643`, three `vector call`s gave three request lines (`200 GET /hello/greet`, with method and operation), the strip showed 1 worker, 3 served, p99 0.41 ms, error rate 0, and Stop ended it with no process left |
| `vector pulse --follow` by hand | WSL | `… \| head -1` printed one frame, then both ends exited 0 with nothing on stderr. In a new project with Pulse off: empty frames, and no `.vector` folder was made |
| Studio page, 23 Dec (third check) | the real page and bundle in headless Edge with a stub host, theme values on `<html>` as VS Code sets them, dark, light, high contrast dark and high contrast light (body with both classes), 6,000 log lines | 53 checks per theme: header, the wordmark that fits the theme, strip, setup card, method and status colors really colored (not the plain foreground), 409 orange and 5xx red, logs capped at 5,000, level, route and regex filters, follow, full width (and that it ends outside Logs), copy, trace from a request line, Ctrl+K search by keyboard only, Run after a crash, the address mismatch first, Turn on Pulse keeps its focus. 37 contrast measures per theme, all 4.5:1 or more. No CSP violation, no script error. The second check had measured uncolored text: its theme values sat on `body` while the color tokens sat on `:root`, so every colored text fell back to the foreground; the tokens now sit on `body` |
| VS Code tests, 23 Dec (third check) | VS Code 1.151 test host on Windows, an empty workspace | 127 passing (the unit suites plus activation, commands, Studio once, Show live logs, Stop, icon and Ctrl+K), 11 pending: the real-project suite and the fake-server test. No "Webview is disposed" in the log |
| Run inside VS Code | the same test host with a fake project (VS Code run as Node is its `vector`) | 128 passing: **Run owns the server** started a real child process through the extension, reached running at its address, Stop ended it, a crash gave failed with its error lines, and Run worked again after it |
| VS Code tests | VS Code 1.151 test host on Windows, the project as workspace, the real CLI | 99 passing: activation, every command registered, Studio opens once, the Operations view lists the declared routes with Rust, Go to code for a declared route and for a method, the hover, Copy as curl, Check (no problems), Debug adds one launch configuration, Call in Vector Studio |
| Every CLI form the extension runs | the same arguments, by hand | `explain`, `check`, `export openapi --output`, `build --native --output`, `call` (create, get, update with version and a 409 on a stale one, page, command, delete, then 404), `secrets list`, `set` on standard input, `remove`, `pulse` |
| Studio page | the real page and bundle in headless Edge with a stub host and real data, in dark, light and high contrast theme colors | renders; no CSP violation; no script error; Headers and Copy curl work |

Not checked for real: the Studio page inside VS Code's own webview (its tests cannot see a webview), a live `/openapi.json` (no such route on this branch yet), live streams, starting the debugger (`ms-python.debugpy` was not installed in the test host), Reopen in WSL, the Create .venv dialogs (its script was run for real in WSL: with Python 3.15 it made `.venv` and installed the wheel, `.venv/bin/vector` has `pulse --follow`; with Python 3.14 pip refused the wheel and the terminal stayed open on the error), and the Ctrl+K keybinding inside VS Code (the page's own Ctrl+K was checked).

## 📁 Files

- `src/extension.ts`: entry point, commands and events.
- `src/devserver.ts`: the app server Run starts, its terminal, its 5,000 log lines and the Pulse feed.
- `src/core/`: pure logic, no `vscode` import, so it is unit tested: arguments and curl (`args.ts`), JSON parsing, saved requests, finding an operation or a declared route by line (`locate.ts`), OpenAPI shapes and sample bodies (`openapi.ts`), Rust or Python (`native.ts`), the route explorer (`explorer.ts`), the JSON view (`jsonview.ts`), the debug configuration (`launch.ts`), log lines, levels and search (`logs.ts`), the server state and `vector.toml` facts (`devserver.ts`), the live strip (`metrics.ts`), search everywhere (`palette.ts`), the setup card (`setup.ts`), and the owned processes (`process.ts`, no `vscode` import, so it is tested with real child processes).
- `src/cli.ts`: runs the CLI with no shell, a timeout and bounded output.
- `src/state.ts`, `src/tree.ts`, `src/hover.ts`, `src/problems.ts`, `src/tests.ts`, `src/commands.ts`: the features above.
- `src/studio/`: the Studio host (`panel.ts`), its page (`html.ts`), the message types (`protocol.ts`), the live stream reader (`live.ts`) and the small https JSON reader (`fetch.ts`).
- `src/webview/studio.ts`: the Studio page script. Type-checked by `tsconfig.webview.json` and bundled by esbuild into `out/webview/studio.js` (`npm run compile`).
- `media/studio.css`: the Studio styles. `media/icon.svg`: the activity bar icon (the V mark, one color). `media/icon.png`: the extension icon. `media/logo.png`, `media/logo-dark.png`, `media/mark.svg`: the Studio header.
- `src/core/scenario.ts`, `diff.ts`, `pulse.ts`, `sse.ts`: the pure logic of the Studio views.
- `src/test/`: the unit suites (`suite/core.test.ts`, `suite/studio.test.ts`, `suite/features.test.ts`, `suite/live.test.ts`), the VS Code suite (`suite/extension.test.ts`) and the runner.
