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

With Vector2API 2.0 as it is today:

| You get | How |
| --- | --- |
| Run, stop, restart the app | Buttons of the Vector2API view. The flavor `dev` uses `vector2 dev` (restarts on each change), `uat` and `release` use `vector2 run` |
| Live log of the app | Output panel, "Vector2API app" |
| The app ends with the editor | Also when the editor or the extension crashes |
| The version of `vector2` | Tooltip of the status bar |

These parts need commands that `vector2` does not have yet. Until your version has them, the extension says "this vector2 is too old for ..." and shows nothing in their place:

| Part | Needs |
| --- | --- |
| Features, routes, contracts and classes in the side bar; lenses **Call**, **Explain**, **Copy as curl** above routes; **Service** and **Used by** above contracts; hover on `@unit`, `@service`, `@repo`, `@contract`, `@query`, `@command`, `@db`; go to definition and references of a contract; the route list and forms of Vector Studio | `vector2 explain --json` |
| Problems in the editor after each save, with quick fixes | `vector2 check --json` |
| Sending a call from Vector Studio | `vector2 call --json` |
| One line for each request, and numbers each second ("Vector2API pulse") | `vector2 pulse --follow --json` |

After you update `vector2`, run **Vector2API: Reload the app**.

## Vector Studio

Routes by feature on the left, a form made from the route's types in the middle, the answer with status, time, headers and body on the right.

- `Ctrl+K` filters the routes, the arrow keys move in the list, `Ctrl+Enter` sends.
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
| `vector2api.url` | `https://localhost:8443` | Where calls go when the extension does not run the app |

## Not there

Debugging, tests, generators, secrets, export, saved requests, scenarios, load tests, live streams and request headers in Vector Studio.

## Build from source

The extension holds a program, `vector2-studio`, in `bin/`. Build one package for each system, from the top of the repository:

```sh
cargo build --profile dist -p v2-studio-server --target x86_64-unknown-linux-musl
mkdir -p editors/vscode/bin
cp target/x86_64-unknown-linux-musl/dist/vector2-studio editors/vscode/bin/
cd editors/vscode && npx @vscode/vsce package --target linux-x64
```

Linux programs are built with musl, so they also start on an older distribution. The other systems: `aarch64-unknown-linux-musl` for `linux-arm64`, `x86_64-pc-windows-msvc` for `win32-x64` (the file ends in `.exe`), `aarch64-apple-darwin` for `darwin-arm64`. Keep only one program in `bin/` for each package.
