# 🚀 Getting started

> [!WARNING]
> Vector2API is alpha and not on PyPI. Today you build it from source. Builds run on Linux first; on Windows use WSL.

## 1. Requirements

- Python **3.15** (`requires-python = "==3.15.*"`).
- [uv](https://docs.astral.sh/uv/) to manage the environment.
- A Rust toolchain. The engine is built with [maturin](https://www.maturin.rs/) (`maturin==1.16.0`).

## 2. Install from source

From the repository root:

```sh
uv sync            # builds the Rust engine with maturin and installs dependencies
uv run vector doctor
```

`vector doctor` checks that this computer can run Vector2API (`python/vector2/cli/doctor.py`).

Optional extras are declared in `pyproject.toml`. Install one with `uv sync --extra <name>`:

| Extra | Adds |
| --- | --- |
| `grpc` | gRPC support (`protobuf`) |
| `graphql` | GraphQL support (`graphql-core`) |
| `mysql` | MySQL driver (`PyMySQL`) |
| `mongodb` | MongoDB driver (`pymongo`) |
| `brokers-redis` | Redis Streams broker |
| `s3`, `gcs`, `azure` | Cloud storage providers |
| `agents` | LangChain and LangGraph integration |

> [!NOTE]
> `vector new` copies the Vector2API that is installed *now* into the new project's `.venv`. It needs no network. So install Vector2API first, then run `vector new`.

### Install from PyPI

> [!NOTE]
> Available once the owner has published `0.2.0`. Until then `pip` finds no such release. Use the wheel below, or build from source.

```sh
pip install vector2api              # the framework; needs Python 3.15
pip install "vector2api[native]"    # also the Rust server, vector2-server (Linux only)
```

`vector2api` ships a source distribution and wheels for Linux x86_64 and aarch64 (manylinux 2.28), macOS arm64 and x86_64, and Windows x86_64. The Linux x86_64 wheel is built with profile-guided optimization. Publishing steps: [Publishing](publishing.md).

### Install a wheel before PyPI

Each run of the `wheels`, `publish` or `release-assets` workflow stores its wheels as workflow artifacts (`wheel-<platform>`, `server-wheel-<platform>` or `pypi-*`). Download one from the run's page on GitHub, then:

```sh
python3.15 -m pip install ./vector2api-0.2.0-cp315-cp315-manylinux_2_28_x86_64.whl
```

The `vector2-server` wheel is a separate file. Install it the same way for `vector run` to find the Rust server. There is no GitHub release yet, so no wheel is attached to one.

## 3. Make a project

```sh
vector new my_shop
cd my_shop
```

`vector new` writes this layout (from `python/vector2/cli/new.py`):

```text
my_shop/
├── app.py                    # App(Hello)
├── vector.toml               # [app], [server], [flavors.release.server]
├── features/
│   ├── __init__.py
│   └── hello/
│       ├── __init__.py
│       ├── models.py         # database tables (Model)
│       ├── schemas.py        # request and answer types
│       └── unit.py           # the routes (@unit class)
├── tests/test_hello.py
├── docs/api.md               # written from the code by `vector docs`
├── .venv/                    # Vector2API copied in
├── README.md  .gitignore
```

Options:

| Flag | Effect |
| --- | --- |
| `--shape monolith\|modular\|services` | Layout, see [project shapes](project-shapes.md). Default `modular`. |
| `--no-venv` | Only write the files. |
| `--docker` | Also write a `Dockerfile` and `.dockerignore`. |

The name must be lower-case letters, digits and `_`, starting with a letter. A name that is a Python keyword is refused.

## 4. The first unit

`features/hello/unit.py` (as generated):

```python
"""The routes of Hello."""

from vector2 import query, unit

from features.hello.schemas import Greeting


@unit
class Hello:
    @query(public=True)
    async def greet(self, name: str = "world") -> Greeting:
        return Greeting(f"Hello, {name}!")
```

`features/hello/schemas.py`:

```python
from dataclasses import dataclass


@dataclass
class Greeting:
    text: str
```

- The class name gives the path: `Hello` is `/hello`, and `greet` is `/hello/greet`.
- `@query` is a read (GET). `@command` is a write (POST by default).
- Parameters and the return type are checked by type. The engine validates before your code runs.

## 5. Run it

```sh
source .venv/bin/activate   # Linux and macOS
vector dev                  # serves the app, reloads after each change
```

In a second terminal:

```sh
vector call Hello.greet name=Ana
```

`vector dev` creates a development certificate for HTTP/3 in `.vector/`. `vector call` trusts this certificate automatically for `localhost`. For other clients, pass `.vector/cert.pem` as the trusted certificate (`--cacert` with `curl --http3-only`).

> [!TIP]
> Run `vector check` to find mistakes without starting the app. Run `vector docs` to refresh `docs/api.md`.

> [!NOTE]
> On Windows, the `.venv` step of `vector new` looks for `.venv/bin/python`, which is a Linux and macOS path. Use `--no-venv` there and make the venv yourself, or build in WSL.

## 6. Test it

```sh
pip install pytest      # once, into the project's .venv
python -m pytest
```

Or use the Vector test runner, see [testing](testing.md).

## 7. Next

- [Config](config.md): `vector.toml`, flavors and secrets.
- [Routing and web](routing-and-web.md): all the route options.
- [Data](data.md): models and the database.
- [CLI](cli.md): every command.
