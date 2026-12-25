<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/logo-dark.png">
    <img src="../assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# 🚀 Getting started

This page gets you from nothing to a running backend in about one minute. Then you add your first route.

> [!IMPORTANT]
> Vector2API is alpha. Run it on Linux. On Windows, most daily commands work; see [Windows](#windows-unsigned-build).
> The wheel is for Python 3.15 on Linux (x86_64 and aarch64) and Windows (x86_64).

## 1. Install

Install it from PyPI:

```sh
python3.15 -m venv venv
source venv/bin/activate
pip install vector2api
```

> [!NOTE]
> `pip install "vector2api[native]"` also installs `vector2-server`, the Rust server for apps that need no Python (Linux only). pip picks the right wheel for x86_64 or ARM. The files are also on the [release page](https://github.com/kishore-bot/Vector2Api/releases).
>
> This installs 0.3.0. Login, roles and other newer parts are in the pre-release 0.4.0: see [how to install it](upgrade-to-0-4.md#install).

Check the install:

```sh
vector doctor
```

Real output:

```text
ok    python: 3.15
ok    engine: loaded
ok    os: Linux
ok    udp buffer: 4194304
ok    curl http3: supported
```

## 2. Make a project

```sh
vector new myapp
cd myapp
```

Real output (trimmed):

```text
wrote  myapp/app.py
wrote  myapp/features/hello/unit.py
...
wrote  myapp/docs/api.md
made   myapp/.venv

Next: cd myapp, then read README.md
```

`vector new` copies the Vector2API that is installed now into the project's `.venv`. It needs no network.

## 3. Start it

```sh
source .venv/bin/activate
vector dev
```

Real output:

```text
ready  https://localhost:8443 in 0.15 s
```

`vector dev` makes a development certificate in `.vector/cert.pem`. On Linux and macOS, a `.vector` that is a link, or that belongs to somebody else than you, root or the owner of the project, is refused, and a key that others can read is made new. It serves the app on port 8443 and reloads after each change. Leave it running.

Use `vector dev --sql` to print the handler, database, and a redacted query template for each statement. The template shows structure with identifiers and values masked. Handwritten SQL shows its query verb.

## 4. Make the first call

In a second terminal, in `myapp`:

```sh
curl --http3-only --cacert .vector/cert.pem "https://localhost:8443/hello/greet?name=Ana"
```

Real output:

```text
{"text":"Hello, Ana!"}
```

The same call with the CLI:

```sh
vector call Hello.greet name=Ana
```

Real output:

```text
{
  "text": "Hello, Ana!"
}
```

### Other protocols

| Protocol | How | Status |
| --- | --- | --- |
| HTTP/3 | `curl --http3-only --cacert .vector/cert.pem ...` | On by default |
| HTTP/2 and HTTP/1.1 | Add `http_tcp = true` under `[server]` in `vector.toml`, then restart `vector dev` | Works. HTTP/1.1 keeps the connection open for up to 1,000 requests, and closes it after 30 s without one |

With `http_tcp = true`, `curl --http2` and `curl --http1.1` return the same JSON.

> [!NOTE]
> `curl --http3-only` needs a curl built with HTTP/3 (ngtcp2 and nghttp3). Check with `curl -V`. If it is missing, use `vector call`.

## 5. Add your first route

Three small steps. Keep `vector dev` running.

### Step 1: a route with a query value

Add this method to `Hello` in `features/hello/unit.py`:

```python
    @query(public=True)
    async def shout(self, name: str = "world") -> Greeting:
        return Greeting(f"HELLO, {name.upper()}!")
```

The route is `GET /hello/shout`. The name `shout` gives the path. Call it:

```sh
vector call Hello.shout name=Ana
```

Real output:

```text
{
  "text": "HELLO, ANA!"
}
```

### Step 2: a route with a body

Add the body type to `features/hello/schemas.py`:

```python
@dataclass
class NewNote:
    text: str
```

Add the import and this method to `features/hello/unit.py`. Put `command` and `NewNote` in the imports at the top:

```python
from vector2 import command, query, unit

from features.hello.schemas import Greeting, NewNote

# ... inside class Hello:
    @command(public=True)
    async def note(self, new: NewNote) -> Greeting:
        return Greeting(f"Noted: {new.text}")
```

A `@command` is a write. Its route is `POST /hello/note`. Call it with the CLI:

```sh
vector call Hello.note --data '{"text":"tea"}'
```

Real output:

```text
{
  "text": "Noted: tea"
}
```

Or with curl:

```sh
curl --http3-only --cacert .vector/cert.pem -X POST \
  -H "content-type: application/json" -d '{"text":"tea"}' \
  https://localhost:8443/hello/note
```

Real output:

```text
HTTP/3 200 
content-type: application/json

{"text":"Noted: tea"}
```

### Step 3: a test

Add these tests to `tests/test_hello.py`:

```python
def test_shout():
    assert asyncio.run(Hello().shout("Ana")).text == "HELLO, ANA!"


def test_note():
    assert asyncio.run(Hello().note(NewNote("tea"))).text == "Noted: tea"
```

Add `from features.hello.schemas import NewNote` at the top of that file. Install pytest once, then run the tests:

```sh
pip install pytest
python -m pytest
```

Real output (trimmed):

```text
platform linux -- Python 3.15.3, pytest-9.2.0, pluggy-1.7.0
collected 3 items

tests/test_hello.py ...                                                  [100%]

============================== 3 passed in 0.14s ===============================
```

Run `vector check` to find mistakes without starting the app. `vector docs` (also run by `vector dev`) writes `docs/api.md` from your code.

## 6. Next steps

- [Tutorial](tutorial.md): a task app with login, roles, search and totals, step by step (0.4.0).
- [Example: a shop](../../examples/shop/README.md): two tenants, a database, migrations, a call between units, and tests.
- [Config](config.md): `vector.toml`, flavors, and secrets.
- [Routing and web](routing-and-web.md): all route options.
- [Data](data.md): models, the database, and migrations.
- [Testing](testing.md): `vector test`, `TestApp`, and scenarios.
- [CLI](cli.md): every command.

## Windows (unsigned build)

The Windows wheel is not signed yet. From version 0.3.0, install it the same way, with Python 3.15:

```powershell
uv venv --python 3.15 .venv
uv pip install vector2api
vector doctor
```

| Command | On Windows | Notes |
| --- | --- | --- |
| `vector new` | Works | Writes the app and its `.venv` |
| `vector dev` | Works | Reloads when a file changes. Stops cleanly with Ctrl+C |
| `vector run` | Works with one worker | Several workers need Linux (set `workers = 1`) |
| `vector test` | Works | `--database` needs Linux |
| `vector call` | Works | Also with `--load` |
| `vector check`, `explain`, `config` | Works | |
| `vector doctor` | Works | Says what needs Linux |
| `vector db`, `vector jobs` | Needs a PostgreSQL server | Refuse with one clear line without `[database]`; not yet tested against a server on Windows |
| `vector profile` | Needs Linux | |
| `vector mcp`, `vector guard`, `vector pulse` | Needs Linux | |
| `vector build --native` (`vector2-server`) | Needs Linux | |
| AI sandbox for tool code | Needs Linux | Refuses unless `allow_weak=True` |

Use WSL for anything marked "Needs Linux". On Windows the wheel is **unsigned**: Windows may warn about it, and Smart App Control or a company policy can block the engine file (`vector2._native`). `vector doctor` says whether the engine loads.

Ask `vector doctor` first. It checks Python, the engine, the OS and the curl HTTP/3 support.

## Build from source

Use this only if you change Vector2API itself. From the repository root:

```sh
uv sync            # builds the Rust engine with maturin and installs dependencies
uv run vector doctor
```

Optional extras are in `pyproject.toml`. Install one with `uv sync --extra <name>`: `grpc`, `graphql`, `mysql`, `mongodb`, `brokers-redis`, `s3`, `gcs`, `azure`, `agents`.
