<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/logo-dark.png">
    <img src="../assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# 🚀 Getting started

This page gets you from nothing to a running backend in about one minute. Then you add your first route.

> [!IMPORTANT]
> Vector2API is alpha. Run it on Linux. On Windows, use WSL (Ubuntu or Arch).
> The wheel is for Python 3.15 on Linux (x86_64 and aarch64).

## 1. Install

Vector2API is not on PyPI yet. Install the wheel from the v0.2.0 release:

```sh
python3.15 -m venv venv
source venv/bin/activate
pip install https://github.com/kishore-bot/Vector2Api/releases/download/v0.2.0/vector2api-0.2.0-cp315-cp315-manylinux_2_28_x86_64.whl
```

> [!NOTE]
> The same release page has `vector2-server`, the Rust server for apps that need no Python (Linux only). After the PyPI release, `pip install vector2api` installs the framework, and `pip install "vector2api[native]"` installs both. See [Publishing](publishing.md). On an ARM Linux machine, use the `manylinux_2_28_aarch64` wheel from the same release page.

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

`vector dev` makes a development certificate in `.vector/cert.pem`. It serves the app on port 8443 and reloads after each change. Leave it running.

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
| HTTP/2 and HTTP/1.1 | Add `http_tcp = true` under `[server]` in `vector.toml`, then restart `vector dev` | Works. HTTP/1.1 closes the connection after each answer. Keep-alive is not done yet |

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

- [Example: a shop](../../examples/shop/README.md): two tenants, a database, migrations, a call between units, and tests.
- [Config](config.md): `vector.toml`, flavors, and secrets.
- [Routing and web](routing-and-web.md): all route options.
- [Data](data.md): models, the database, and migrations.
- [Testing](testing.md): `vector test`, `TestApp`, and scenarios.
- [CLI](cli.md): every command.

## Build from source

Use this only if you change Vector2API itself. From the repository root:

```sh
uv sync            # builds the Rust engine with maturin and installs dependencies
uv run vector doctor
```

Optional extras are in `pyproject.toml`. Install one with `uv sync --extra <name>`: `grpc`, `graphql`, `mysql`, `mongodb`, `brokers-redis`, `s3`, `gcs`, `azure`, `agents`.
