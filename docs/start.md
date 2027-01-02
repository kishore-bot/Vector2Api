# Start

Vector2API lets you write typed Python classes. A Rust engine serves them over
HTTP. You write the classes; the engine routes the calls, checks the input and
writes the answers.

## Install

Python 3.15, 3.14 or 3.13 on Linux or Windows, x86-64:

```bash
uv venv --python 3.15
uv pip install "vector2api==2.0.0b3"
```

This is a test version; [PyPI](https://pypi.org/project/vector2api/#history) shows whether
it is out. Without the exact number uv and pip give you an older version that works in
another way. Run the commands below with `uv run --no-project vector2 ...`, or
activate `.venv` first.

3.15 is the best choice for a new app. On the older two:

| | 3.14 | 3.13 |
| --- | --- | --- |
| `lazy import` as a word in the code | no, use [`[imports] lazy`](injection.md#lazy-imports) | no, the same |
| A class that names a class further down the file | works | write the name as a text: `-> "Later"` |
| `vector2 profiler`, "Slow code" in Studio | no | no |

## A new app

```bash
vector2 new shop
cd shop
vector2 check
vector2 dev
```

It makes a small app with one feature in `features/greetings/`, `vector.toml`,
`.gitignore`, `AGENTS.md` for coding agents and `.venv`. `new` puts
the engine into `.venv`: run `.venv/bin/vector2` there (`.venv\Scripts\vector2` on
Windows). More in [tools.md](tools.md).

## A first app by hand

Make a folder `hello` with two files.

`vector.toml` holds the settings of the app:

```toml
[app]
name = "hello"

[server]
http_tcp = true
```

`http_tcp = true` also answers over TCP (HTTP/1.1 and HTTP/2). The default is
HTTP/3 only, over UDP, so `curl` cannot reach the server without it.

`app.py` holds the code:

```python
from dataclasses import dataclass

from vector2 import App, query, unit


@dataclass
class Hello:
    message: str


@unit
class Greetings:
    @query(public=True)
    def hello(self) -> Hello:
        return Hello("hello")


app = App(Greetings)
```

```http
GET /greetings/hello -> 200 {"message":"hello"}
```

The class `Greetings` becomes the path `/greetings`. The method `hello` becomes
`/greetings/hello` under it. See [handlers.md](handlers.md).

## Run it

In the folder, run:

```bash
vector2 dev
```

It prints one line when the server is ready:

```text
ready  https://127.0.0.1:8443 in 0.07 s
```

Then, in another terminal:

```bash
curl -k https://127.0.0.1:8443/greetings/hello
```

```text
{"message":"hello"}
```

`dev` makes its own self-signed certificate in a `.vector` folder next to
`app.py`. That is why `curl` needs `-k`. Do not commit `.vector`.

## The commands

| Command | What it does |
| --- | --- |
| `vector2 new NAME` | Makes a new app. See [tools.md](tools.md). |
| `vector2 new feature NAME [FIELD:TYPE ...]` | Adds a working feature to the app of this folder: add, list, one, change, remove, and its tests. See [tools.md](tools.md#new-feature). |
| `vector2 build` | One file of your app for a server, with its own Python. From `vector2 install build`. See [build.md](build.md). |
| `vector2 new container` | Adds a container file for Podman and Docker. See [container.md](container.md). |
| `vector2 split NAME` / `join NAME` | Gives a feature its own service, or takes it back. |
| `vector2 dev` | Serves the app in the `dev` flavor. It starts again after each change of a `.py` or `.toml` file. A mistake in the code keeps the old version running. |
| `vector2 run` | Serves the app as `vector.toml` says. The flavor is `release` unless you pass `--flavor`. Stops on SIGTERM or Ctrl+C after the running requests end and the modules have stored their own work, within `[limits] drain`. A second signal cuts them off. A handler that never returns cannot hold the server: it is ended 20 s after `drain`, or 5 s after a second signal, with exit code 1, and the log names the handler. |
| `vector2 check` | Imports the app, prints its routes and checks the rules of every flavor. It exits with 1 when a rule is broken. Importing runs your code, so check only code you trust. |
| `vector2 install NAME` | Adds a module, such as `csv`. See [modules.md](modules.md). |
| `vector2 update [VERSION]` | Brings the engine and all modules to the newest version, or to this one. See [modules.md](modules.md#update). |
| `vector2 remove NAME` | Takes a module out again. |
| `vector2 list` | Shows the modules: installed, available and not built yet. |
| `vector2 info NAME` | Shows what a module does and needs. |
| `vector2 secrets set NAME` | Stores a secret. See [settings.md](settings.md#secrets). |
| `vector2 --version` | Prints the version. |

`--host` and `--port` on `dev` and `run` set the address. Without them, the
`[server]` section decides, and the default port is 8443.

The target is `app.py` by default. Give another file, such as `shop/app.py`, or
add `:name` when a file has more than one `App`:

```bash
vector2 check app.py:api
```

If the file has two apps and you give no name, `check` asks you to pick one.

## Flavors

A flavor is a set of values for one place: `dev`, `uat` or `release`.

- `dev` is for your laptop. It makes its own certificate and accepts fixed
  tokens (see [handlers.md](handlers.md)).
- `uat` and `release` need real certificates. A flavor can change single values
  of `vector.toml`:

```toml
[flavors.uat.server]
port = 9443
```

Set the certificate and key for `uat` and `release`. Paths are relative to
`vector.toml`:

```toml
[server]
cert = "certs/server.pem"
key = "certs/server.key"
```

`vector2 run` refuses to start without them, and `vector2 check` checks every
flavor, so a missing certificate in `uat` is reported even by `check` in `dev`.
Only `dev`, `uat` and `release` exist. Details are in [settings.md](settings.md).

Next: [handlers.md](handlers.md), [types.md](types.md),
[injection.md](injection.md), [settings.md](settings.md).
