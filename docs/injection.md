# Injection

A provider makes an object that a unit or a handler needs. You do not create
the objects yourself, and a client never sends them.

## Providers

`@provider` on a class or a function marks it as a provider. The engine finds
it by its type, so you do not list it in `App`.

```python
from collections.abc import Iterator
from dataclasses import dataclass

from vector2 import App, Inject, on_start, on_stop, provider, query, unit


class Store:
    def __init__(self) -> None:
        self.log: list[str] = []


@provider
def store_of() -> Iterator[Store]:
    store = Store()
    yield store
    store.log.append("closed")


@provider(scope="request")
class Visit:
    def __init__(self, store: Store) -> None:
        self.store = store


@dataclass
class Hello:
    text: str


@unit
class Greetings:
    store: Store

    @on_start
    async def opened(self) -> None:
        self.store.log.append("started")

    @on_stop
    async def stopped(self) -> None:
        self.store.log.append("stopped")

    @query(public=True)
    def hello(self, visit: Inject[Visit]) -> Hello:
        return Hello("hello")


app = App(Greetings)
```

```http
GET /greetings/hello -> 200 {"text":"hello"}
```

## Scope

| Scope | How many | Use it for |
| --- | --- | --- |
| `app` (the default) | one for the whole app | a pool, a client, settings in memory |
| `request` | one for each request | something that belongs to one call |

A unit asks for a provider by its type in the class body: `store: Store`. A
handler asks for a provider with `Inject[...]` in its parameters. A request-scope
provider may ask for app-scope ones, as `Visit` asks for `Store`.

`Inject[T]` is for handler parameters only. Units use plain annotations.

## Cleanup with yield

A provider function that yields closes when the app stops (app scope) or when the
request ends (request scope). The code after `yield` runs then. The `store` above
gets `"closed"` in its log when the app stops, after the units have stopped.

## Start and stop

`@on_start` and `@on_stop` mark an `async def` method of a unit. `on_start` runs
before the app serves; a start over `timeout` seconds (default 10) stops the app.
`on_stop` runs when the app stops; a stop over `timeout` is cut off. In the
example, `started` is logged before the first request and `stopped` before the
providers close.

## Names

When two providers give the same type, give each one a name and ask for it with
`Named`:

```python
from typing import Annotated

from vector2 import Named

@unit
class Reports:
    pool: Annotated[Pool, Named("reports")]
```

A name that matches nothing stops the app.

## Tests: replace

`App(..., replace=[...])` puts a fake in the place of a provider. The fake is a
subclass of the real provider class, with the methods changed:

```python
from vector2 import App, provider, query, unit


@provider
class Store:
    def read(self) -> str:
        return "real"


class FakeStore(Store):
    def read(self) -> str:
        return "fake"


@unit
class Greetings:
    store: Store

    @query(public=True)
    def read(self) -> str:
        return self.store.read()


app = App(Greetings, replace=[FakeStore])
```

```http
GET /greetings/read -> 200 "fake"
```

`replace=` must match exactly one provider. One that matches nothing stops the
app with `must match exactly one`.

Back to [handlers.md](handlers.md).
