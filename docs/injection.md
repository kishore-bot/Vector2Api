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

A request-scope provider also gets the error of the request at its `yield`, so
it can undo what it did:

```python
@provider(scope="request")
def held() -> Iterator[Hold]:
    hold = Hold()
    try:
        yield hold
    except PaymentDown:
        hold.undo()
        raise
```

Raise it again. A provider that keeps the error to itself turns the request into
a 500: the client never hears that something was done when it was not. To change
the answer, use [`@on_error`](errors.md#errors-that-become-answers-on_error).

## Interfaces: `gives=`

A class that asks for an interface, such as a `Protocol`, gets the provider that
says it gives it:

```python
class Greeter(Protocol):
    def hello(self) -> str: ...


@provider(gives=Greeter)
class English:
    def hello(self) -> str:
        return "hello"
```

A unit then writes `greeter: Greeter`. A class that lacks a method of the
interface stops the start. A provider function says what it gives in its return
type.

## All of a kind: `list[T]`

`dials: list[Dial]` gets every provider whose class is a `Dial`:

```python
class Dial:
    def name(self) -> str:
        return "?"


@provider
class Left(Dial):
    def name(self) -> str:
        return "left"


@provider
class Right(Dial):
    def name(self) -> str:
        return "right"


@unit
class Panel:
    dials: list[Dial]
```

## One provider for each flavor: `flavor=`

`flavor=` says where a provider is used: `flavor="release"` or
`flavor=("dev", "uat")`. `@service` and `@repo` take it too.

```python
@provider(flavor="release", gives=Mail)
class RealMail: ...


@provider(flavor=("dev", "uat"), gives=Mail)
class PrintedMail: ...
```

When the flavor in use has no provider of a type that is asked for, the app does
not start and says which flavor.

## Start and stop

`@on_start` and `@on_stop` mark an `async def` method. `on_start` runs before the
app serves; a start over `timeout` seconds (default 10) stops the app. `on_stop`
runs when the app stops; a stop over `timeout` is cut off. In the first example,
`started` is logged before the first request and `stopped` before the providers
close.

They work on every class that is made once for the app: a unit, a service, a repo
or a provider. What a class asks for starts before it and stops after it. A mark
that could never run, such as on a class made for each request or on a class that
nothing asks for, stops the start, and `vector2 check` says it too.

```python
from vector2 import App, on_start, query, service, unit


@service
class Prices:
    tea: int = 0

    @on_start
    async def load(self) -> None:
        self.tea = 3


@unit
class Menu:
    prices: Prices

    @query(public=True)
    def tea(self) -> int:
        return self.prices.tea


app = App(Menu)
```

```http
GET /menu/tea -> 200 3
```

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

## Lazy objects

A service that is slow to make, or that few calls need, can wait for its first use:

```python
from vector2 import App, blocking, on, on_start, query, service, unit


@service(lazy=True)
class ReportModel:
    @on_start(timeout=60)
    @on(blocking)
    def load(self) -> None:
        self.words = sorted(set(open("words.txt", encoding="utf-8").read().split()))

    def has(self, word: str) -> bool:
        return word in self.words


@unit
class Reports:
    model: ReportModel            # nothing else changes

    @query(public=True)
    async def known(self, word: str) -> bool:
        return self.model.has(word)


app = App(Reports)
```

`@repo(lazy=True)` and `@provider(lazy=True)` on a class do the same.

- The wiring is checked at the start as always: types, circles, flavors. Only the
  `__init__` and the `@on_start` wait.
- It is made before the first call that can reach it: a route, a stream, a session, a
  job, an `@on_success` or a call of another feature or service. Later calls do not wait.
- The engine knows what a unit holds, not which method uses it, so the first call of ANY
  route of `Reports` makes the model. To bind it to one route, take it there:
  `model: Inject[ReportModel]`.
- Who may not call a route starts nothing: login, permission and guards come first.
- Many first calls make one object. A call that is given up does not stop the making.
- When it fails, the calls that need it get 503 with `Retry-After`; the reason is in the
  log. The next try comes after 1 second, then 2, up to 30.
- It is the app's own work: it sees no caller and no tenant of the call that came first.
- `@on_stop` runs only when it was made.
- Something that is used at the start is made at the start: a guard, or an object that
  another one takes in its `__init__` or holds beside an `@on_start`. `vector2 check`
  says so.
- A provider function cannot be lazy: write a class.

A slow `__init__` holds up all requests while it runs. Load in an `@on_start` with
[`@on(blocking)`](threads.md), as above.

## Lazy imports

Python 3.15 has `lazy import`: a module is loaded when its name is used first. Use it
for a large library that few requests need:

```python
lazy import pandas as pd

@unit
class Reports:
    @query
    def total(self) -> int:
        return int(pd.read_csv("sales.csv")["sum"].sum())   # pandas is loaded here
```

- Files of the app are loaded at the start all the same, also behind a lazy name: the
  engine must see every service. `lazy` before them gains nothing and breaks nothing.
- A lazy library that is not installed stops the start, with the file and the line.
- The first request that uses the library waits for it, and so do the other requests of
  that worker. Use it in a method with [`@on(blocking)`](threads.md), or not at all for
  what every request needs.
- `python -X lazy_imports=all` works too.

Back to [handlers.md](handlers.md).
