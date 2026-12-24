# 🧩 VS Code extension

> [!NOTE]
> The extension is **0.1.0**. On 23 Dec 2026 its 123 unit tests passed, and 128 tests passed in VS Code's own test host on Windows, Run with a real child process included; Run with the real CLI also worked in a WSL window (its 10 tests against a real project were skipped in that run; they passed in an earlier run). It is not published to any marketplace. Build it from `editors/vscode/`.

The extension runs the `vector` CLI and reads its JSON. It holds no framework logic, so the editor and the framework cannot disagree. Nothing leaves your machine.

Full feature list, settings, views and build steps: [`editors/vscode/README.md`](../../editors/vscode/README.md).

## ✨ What you get

| Feature | Command |
| --- | --- |
| ▶️ Run the app | **Vector2API: Run app with live logs** (`vector dev app.py`, owned by the extension; `vector run --flavor dev` on Windows). **Stop app**, **Restart app** |
| 📜 Live logs | Studio's **Logs** view: level colors and filters, unit or route, text or regex search, follow, copy, clear, full width, one line per request with a link to its trace. 5,000 lines kept |
| 📈 Live strip | req/s, p99, error rate, in flight, workers, from `vector pulse --follow` |
| 🔍 Search everywhere | Ctrl+K in Studio: routes, units, models, history, saved requests, scenarios, log lines, actions |
| 🐞 Debug | **Vector2API: Debug app** (adds a `debugpy` launch config, needs the Python Debugger extension) |
| 🗺️ Operations view | Units, then routes, with access and a Rust mark for declared routes that need no Python. Click to go to the code |
| 🔎 Explain hover | Access, transaction, middleware, cache, MCP, rules, and Rust or Python |
| ⚠️ Problems | **Vector2API: Check** (`vector check --json`), also on save |
| 🧪 Tests | Runs `vector test` from the Test view |
| 🧱 Generators | **Vector2API: New unit** (`vector g unit`) |
| 🔐 Secrets | **Vector2API: Secrets**. Values go through a hidden box and standard input |
| 📤 Export | **Vector2API: Export** (OpenAPI, Postman, Bruno) |
| 📋 Copy as curl | From a route in the view or the Studio. The token stays `$VECTOR_TOKEN` |
| 🖥️ Vector Studio | Header with the app, its server state and quick actions (Run, Stop, Check, Build native); route explorer colored by method with Rust and Python badges; request panel with bodies from OpenAPI; answer colored by status class, with colored JSON and timing bars; history, scenarios, API diff, errors, MCP view, load test, live streams; a setup card when the CLI is missing |

## 🎛️ Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `vector2api.cliPath` | empty | Path to the `vector` command |
| `vector2api.studio.url` | `https://localhost:8443` | Base URL of the running app |
| `vector2api.studio.caFile` | empty | Certificate to trust. Empty uses the project's dev certificate |
| `vector2api.studio.identities` | `[]` | Identities for "Call as". No tokens here |
| `vector2api.requestTimeoutSeconds` | `10` | Seconds to wait for one call |
| `vector2api.checkOnSave` | `true` | Run `vector check` after saving a Python file |

## 📡 Live logs and Pulse

Run starts the app as a child process of the extension, so its output can show in Studio. The same output shows in a terminal named "Vector2API server". For one line per request and the numbers of the strip, Studio runs `vector pulse --follow`, which needs Pulse on and Linux (WSL on Windows):

```toml
[flavors.dev.pulse]
enabled = true
sample_every = 1   # every request; p99 needs this
```

The strip's **Turn on Pulse for dev** button adds exactly this block, after a confirm. Details: [`editors/vscode/README.md`](../../editors/vscode/README.md#-where-the-live-data-comes-from).

## 🔒 Rules that protect you

- Tokens are stored in VS Code's secret storage and passed to the CLI as `VECTOR_TOKEN`. They are never shown and never put on a command line.
- Saved requests in `.vector/requests/` hold no tokens. A new project ignores `.vector/` in Git; Studio says how to commit the requests anyway.
- A call to a host other than this computer asks for confirmation.
- Vector Studio's page uses a strict Content Security Policy: no remote resources and no network from the page.
- Studio changes `vector.toml` only with **Turn on Pulse for dev**, and only after you confirm. **Create .venv** installs only the wheel or checkout you pick (it does not install from PyPI yet), in a terminal you can see, after a confirm.

## 🛠️ Build

```sh
cd editors/vscode
npm ci
npm run compile          # TypeScript to out/, and the Studio page bundle
npm run test:unit        # pure logic, no VS Code needed
```

`npm run test:vscode` starts VS Code and runs its suites. With `VECTOR_TEST_PROJECT=/path/to/project` it also drives the commands against that project. It needs a desktop: a bare WSL lacks the GUI libraries. To try the extension, open `editors/vscode` in VS Code and press F5.

### Tests on Windows with the build in WSL

When Node is only in WSL: build there, copy `out/` and `node_modules/` into `editors/vscode` on Windows, and start the installed VS Code as the test host with a user data folder of its own, so it does not touch your open window:

```sh
# in WSL, in a copy of editors/vscode
npm ci && npm run compile && tar -cf built.tar out node_modules
# on Windows (Git Bash), in editors/vscode
tar -xf built.tar
"$LOCALAPPDATA/Programs/Microsoft VS Code/Code.exe" <empty folder or a project> \
  --extensionDevelopmentPath="$PWD" --extensionTestsPath="$PWD/out/test/suite/index" \
  --user-data-dir=<new folder> --extensions-dir=<new folder>/ext \
  --disable-workspace-trust --skip-welcome --skip-release-notes --disable-updates
```

The test host prints the mocha results to its standard output, and exits with a non-zero code when a test fails.

With a folder that holds `vector.toml`, the scripts `run` and `explain` and a `mode.txt`, set `VECTOR_TEST_RUN_AS_NODE=1`, `VECTOR_TEST_CLI=<path of Code.exe>` and `VECTOR_TEST_FAKE_SERVER=<that folder>`, and open that folder: the test **Run owns the server** then starts a real child process through Run, stops it, lets it crash, and runs it again. VS Code itself, run as Node, is the fake `vector`, so `vector run …` runs the script `run`.

### Try it in a WSL window

Live request lines and the strip need Linux, so open the project in WSL with the extension from a WSL copy of `editors/vscode` (built there with `npm ci && npm run compile`):

```sh
code --new-window --remote wsl+<distro> \
  --extensionDevelopmentPath=vscode-remote://wsl+<distro>/<path of the copy> \
  --folder-uri vscode-remote://wsl+<distro>/<path of the project in WSL>
```

If VS Code asks whether you trust the folder, say yes: in restricted mode the extension stays off. `vector call` goes to port 8443 unless you give `--url`; Studio's own calls use `vector2api.studio.url`. A window opened this way already reloads its extension with **Developer: Reload Window**.
