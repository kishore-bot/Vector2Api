<p align="center"><img src="https://raw.githubusercontent.com/kishore-bot/Vector2Api/dev/docs/assets/logo.png" alt="Vector2API" width="420"></p>

# Vector2API

**Write Python. Rust serves it.** A Python backend framework with an HTTP/3 engine in Rust.

> **Alpha.** Needs Python 3.15. Run it on Linux; on Windows use WSL.

```sh
pip install vector2api
vector new myapp
cd myapp
vector dev
```

```python
from vector2 import query, unit


@unit
class Hello:
    @query(public=True)
    async def greet(self, name: str = "world") -> str:
        return f"Hello, {name}!"
```

- HTTP/3, HTTP/2 and HTTP/1.1 from one Rust engine.
- Typed units: requests are checked before your code runs.
- PostgreSQL models and migrations, with one tenant per caller.
- Declared get, list, create, update and delete routes that run in Rust, without Python.
- Every route declares a permission. Agents reach the app through MCP.

For apps that need no Python at run time, `pip install "vector2api[native]"` adds the Rust server `vector2-server` (Linux).

[Getting started](https://github.com/kishore-bot/Vector2Api/blob/dev/docs/dev/getting-started.md) · [Docs](https://github.com/kishore-bot/Vector2Api/blob/dev/docs/dev/README.md) · [Example](https://github.com/kishore-bot/Vector2Api/tree/dev/examples/shop) · [Changelog](https://github.com/kishore-bot/Vector2Api/blob/dev/CHANGELOG.md) · [Source](https://github.com/kishore-bot/Vector2Api)
