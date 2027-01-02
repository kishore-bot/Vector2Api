# Vector2API for VS Code

Run a Vector2API 2.0 app, see what it is made of and call its routes, without leaving the editor.

The extension works with the `vector2` command of the project's own `.venv`. It never uses another Python, installs nothing and sends nothing anywhere except the calls you send to your app.

## What you need

- VS Code 1.151 or newer.
- A folder with `vector.toml` (also one or two folders below the one you open).
- Vector2API 2.0 installed in the project's `.venv`. Version 2.0 is in development and not on PyPI yet, so you install it from a wheel file. The command **Vector2API: Set up .venv** types the commands into a terminal; you add the path of the wheel and press Enter yourself.
- A trusted folder. In a folder you do not trust the extension is off.
- On Windows with a project in WSL: open the folder in a WSL window.

## What works

| You get | How |
| --- | --- |
| The side panel (the V at the left): **Open Vector Studio**, the state of the app, its routes and classes, suggestions | `vector2 explain --json`, `vector2 check --json` |
| Run, stop, restart the app | Buttons of the side panel. The flavor `dev` uses `vector2 dev` (restarts on each change), `uat` and `release` use `vector2 run` |
| **F5**, or **Debug** above a route: breakpoints in your app | `vector2 dev --debug` and the extension Python Debugger of Microsoft |
| The way of a request below the status of an answer, and **Debug again** when it failed in the handler | `vector2 call --json`, `vector2 dev --debug` |
| Live log of the app | Output panel, "Vector2API app" |
| The app ends with the editor | Also when the editor or the extension crashes |
| The version of `vector2` | Tooltip of the status bar |
| Problems in the editor after each save, with quick fixes; **Suggestions** and **Advisor** (below) | `vector2 check --json` |
| Lenses **Call**, **Debug**, **Explain**, **Copy as curl** above routes; **Service** and **Used by** above contracts; hover, go to definition and references of a contract | `vector2 explain --json` |
| Sending a call from Vector Studio | `vector2 call --json` |
| App (CPU, memory, details), Logs and Inspect (requests, database, jobs, slow code) in Vector Studio | `vector2 pulse`, `db rows`, `jobs`, `profiler`, each with `--json` |

When your `vector2` is older than a part needs, the extension says "this vector2 is too old for ..." and shows nothing in its place.

After you update `vector2`, run **Vector2API: Reload the app**.

## Debugger

Press **F5** in a project without a `launch.json`, or click **Debug** in the side panel. The app starts (or starts again) with a port for the debugger, and VS Code attaches. Nothing to write and nothing to install beside the extension Python Debugger.

**Debug** above a route also sets a breakpoint on its first line and opens the route in Vector Studio. You send the call yourself, since a call may change data. It may take up to an hour while you look. **Debug again**, on the answer of a call that failed in its handler, does the same and sends that call once more.

After a save the new version starts and VS Code attaches again. When you disconnect, the app goes on, and a save does not bring the debugger back. **Run app** starts without it. The debugger works with the flavor `dev` only; a project with a `launch.json` keeps its own F5.

More: the page `docs/debugger.md`.

## Suggestions and Advisor

The part **Suggestions** of the side panel lists what `vector2 check` found: circles first, then personal data, then the rest, each with its file and line. The number on the V counts them.

| Button | What it does |
| --- | --- |
| **Show** | Opens the line |
| **Fix** | Makes the first change that may be made. Only there when there is one |
| **Ignore** | Asks why and writes `# vector2: allow CODE REASON` above the line. Only for warnings about circles, the one kind that reads this comment |
| **Check**, **Format** (beside the title) | `vector2 check`, `vector2 format`. **Format** needs the module: `vector2 install format` |

The tab **Advisor** of Vector Studio shows one suggestion: what, why, the ideas, a drawing of a circle with the step to cut, the change as a diff with **Apply**, and **Copy for my AI agent**.

A change is made only when you click, only to files of the project, and only when they are saved and not changed since the check. Undo of the editor takes it back. It is not tried before: the check runs by itself after it.

## Vector Studio

Routes by feature on the left, a form made from the route's types in the middle, the answer with status, time, headers and body on the right.

- `Ctrl+K` filters the routes, the arrow keys move in the lists and between the tabs, `Ctrl+Enter` sends.
- "Call as" picks an identity. Store its token with **Vector2API: Store a token for an identity**.

## What protects you

- Tokens are kept in the secret storage of VS Code. They reach `vector2 call` as the environment variable `VECTOR_TOKEN`, never on a command line, and are removed from answers before they are shown.
- You are asked before a call to another computer, and before anything runs or is called with the flavor `release`.
- **Copy as curl** quotes every value and writes `$VECTOR_TOKEN`, not the token. On Windows the text is for PowerShell 7.3 or newer: Windows PowerShell 5.1 drops the double quotes of a JSON body.
- The page loads nothing from the network.
- Checking and explaining import the app, so its code runs. This is why the folder must be trusted.

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `vector2api.target` | `app.py` | The app, as `vector2 dev` takes it |
| `vector2api.flavor` | `dev` | `dev`, `uat` or `release` |
| `vector2api.formatOnSave` | off | Format a Python file when it is saved |
| `vector2api.url` | `https://localhost:8443` | Where calls go when the extension does not run the app |

## Not there

Tests, generators, secrets, export, saved requests, scenarios, load tests, live streams and request headers in Vector Studio.

## Build from source

You need Rust and [Bun](https://bun.sh) 1.5 or newer. The extension holds a program, `vector2-studio`, in `bin/`. Build one package for each system, from the top of the repository:

```sh
cargo build --profile dist -p v2-studio-server --target x86_64-unknown-linux-musl
mkdir -p editors/vscode/bin
cp target/x86_64-unknown-linux-musl/dist/vector2-studio editors/vscode/bin/
cd editors/vscode && bunx @vscode/vsce package --no-dependencies --target linux-x64
```

Linux programs are built with musl, so they also start on an older distribution. The other systems: `aarch64-unknown-linux-musl` for `linux-arm64`, `x86_64-pc-windows-msvc` for `win32-x64` (the file ends in `.exe`), `aarch64-apple-darwin` for `darwin-arm64`. Keep only one program in `bin/` for each package.
