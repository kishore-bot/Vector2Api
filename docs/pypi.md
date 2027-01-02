# Vector2API

Write typed Python classes. A Rust engine serves them over HTTP/1.1, HTTP/2 and HTTP/3.

> **2.0.0b4 is a test version.** The API may still change. Without `==2.0.0b4` pip and uv
> give you an older version that works in another way. The stable 2.0.0 is planned for
> 5 January 2027.

```sh
uv venv --python 3.15
uv pip install "vector2api==2.0.0b4"
uv run --no-project vector2 new shop
cd shop
```

```python
from vector2 import App, query, unit


@unit
class Greetings:
    @query(public=True)
    def hello(self, name: str) -> str:
        return f"Hello {name}"


app = App(Greetings)
```

`vector2 check` looks for mistakes, `vector2 dev` serves the app and starts it again when
you save.

## Modules

Databases, jobs, events, login, storage, AI agents and more are modules:

```sh
vector2 install postgres jobs login
```

The files come from the
[release on GitHub](https://github.com/kishore-bot/Vector2Api/releases). This package holds
the SHA-256 of each one, and uv or pip refuses a file with another. **Install modules only
with this command:** names such as `vector2api-csv` are not ours on PyPI.

## What it runs on

Python 3.13, 3.14 and 3.15 on Linux (x86-64, glibc 2.28 or newer) and Windows 10 or 11 (x86-64). The
Windows files are not signed yet, so Smart App Control may block them.

## More

- [Documentation](https://vector2api-docs.vercel.app)
- [Source code](https://github.com/kishore-bot/Vector2Api), Apache-2.0
