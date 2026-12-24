# 💉 Dependency injection

A unit says what it needs by its type. The framework builds it once, shares it,
closes it in reverse order, and checks the whole wiring when the app starts.
A mistake stops the app before it serves.

It works like Android Hilt: you name a type, and the framework finds the
provider for it. You do not write a lookup, and no name is a plain string.

## 🚀 The first example: open, use, close

A provider is a function (or class) marked with `@provider`. A function with
`yield` opens a value, gives it to the code that asks, and runs the code after
`yield` when the app stops.

```python
from collections.abc import AsyncIterator
import asyncio

from vector2 import App, provider, query, unit
from vector2.testing import TestApp


class Database:
    def __init__(self) -> None:
        self.open = True

    def count(self) -> int:
        return 3 if self.open else 0


@provider
async def database() -> AsyncIterator[Database]:
    db = Database()          # open
    yield db                 # use: the app runs here
    db.open = False          # close: after the app stops


@unit
class Orders:
    db: Database             # the framework fills this in by type

    @query(public=True)
    def count(self) -> int:
        return self.db.count()


async def main() -> None:
    async with TestApp(App(Orders)) as test:   # the app starts; Database opens
        print((await test.call("Orders.count")).json)
    # the app stopped; Database closed


asyncio.run(main())
```

On Windows, write `asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)`. This is only
for scripts that start the app themselves; `vector dev` and `vector run` do it for you.

You do not list `database` in `App(...)`. The framework looks for `@provider`
marks in two places: the file that asks, with everything it imports by name, and
the file where the type is written. So keep a provider next to its type. If it is in a
third file, import it in the file that asks. The error message names that file.

## 🧱 Constructor parameters

A provided class may take typed parameters in `__init__`. They are needs, like
typed fields. A parameter with a default keeps its default.

```python
from dataclasses import dataclass

from vector2 import App, provider, query, unit
from vector2.testing import TestApp
import asyncio


@provider
class Clock:
    def now(self) -> str:
        return "noon"


@provider
@dataclass
class Report:
    clock: Clock             # a typed field of a dataclass is a parameter
    title: str = "daily"     # a default is kept


@unit
class Reports:
    report: Report

    @query(public=True)
    def show(self) -> str:
        return f"{self.report.title} at {self.report.clock.now()}"


async def main() -> None:
    async with TestApp(App(Reports)) as test:
        print((await test.call("Reports.show")).json)


asyncio.run(main())
```

A class can have both: its constructor parameters are passed to `__init__`, and
its other typed fields are set after it is made.

## 🙋 A value for each request

`@provider(scope="request")` makes a new value for every request. A handler asks
for it with `Inject[...]`. Its `yield` code runs around that one request.

```python
from collections.abc import AsyncIterator
import asyncio

from vector2 import App, Inject, provider, query, unit
from vector2.testing import TestApp


class Pool:
    pass


@provider
async def pool() -> AsyncIterator[Pool]:
    yield Pool()


class Ticket:
    def __init__(self, pool: Pool) -> None:
        self.pool = pool


@provider(scope="request")
async def ticket(pool: Pool) -> AsyncIterator[Ticket]:
    print("open ticket")
    yield Ticket(pool)
    print("close ticket")


@unit
class Desk:
    @query(public=True)
    async def look(self, ticket: Inject[Ticket]) -> str:
        return "ok" if ticket.pool is not None else "no"


async def main() -> None:
    async with TestApp(App(Desk)) as test:
        print((await test.call("Desk.look")).json)   # open ticket, ok, close ticket


asyncio.run(main())
```

A request value never reaches an app value. A unit that is shared by all
requests cannot ask for a `request` provider, not even through a list or a
constructor.

## 🏷️ Names

When two providers have the same type, give them names. Ask for the one you
need with `Annotated[type, Named("name")]`.

```python
from typing import Annotated

from vector2 import App, Named, provider, unit


class Pool:
    def __init__(self, name: str) -> None:
        self.name = name


@provider
def main_pool() -> Pool:
    return Pool("main")


@provider(name="reports")
def reports_pool() -> Pool:
    return Pool("reports")


@unit
class Stats:
    reports: Annotated[Pool, Named("reports")]
    main: Pool                # no name: the unnamed provider


App(Stats)
```

A handler asks for a named one with `Inject[Annotated[Pool, Named("reports")]]`,
and for all of a kind with `Inject[list[HealthCheck]]`.

Two unnamed providers of one type are an error. So is an unknown name: the
error lists the names that exist.

## 🔌 Interfaces

A provider can say that it gives an interface, such as a `Protocol` or an
abstract base class. The function's return type says it. A class says it with
`gives=`. The framework checks at start that the class really has the members.

```python
from typing import Protocol

from vector2 import App, provider, unit


class Mail(Protocol):
    def send(self, text: str) -> str: ...


@provider(gives=Mail)
class Smtp:
    def send(self, text: str) -> str:
        return "sent " + text


@unit
class Newsletter:
    mail: Mail


App(Newsletter)
```

A protocol matches only its exact type. Nothing is matched by its shape.

## 🧪 Replace a provider in a test

`App(..., replace=[...])` puts a fake in place of one provider. The replaced
provider never opens. The fake extends the class it replaces, or says with `gives=`
what it stands for. It must match exactly one provider of the active flavor. If it
matches none or two, the app does not start.

```python
from collections.abc import AsyncIterator
from typing import Protocol

from vector2 import App, provider, unit


class Mail(Protocol):
    def send(self, text: str) -> str: ...


@provider
async def smtp() -> AsyncIterator[Mail]:
    raise RuntimeError("the real mail server must not open in a test")
    yield  # pragma: no cover


@provider(gives=Mail)
class FakeMail:
    def send(self, text: str) -> str:
        return "fake " + text


@unit
class Newsletter:
    mail: Mail


App(Newsletter, replace=[FakeMail])
```

## 📚 All of a kind

A list of a type gets every provider of that type or its subclasses, in the
order they were found. A list with no provider is an error, unless the field has
a default such as `= []`.

```python
import asyncio

from vector2 import App, provider, query, unit
from vector2.testing import TestApp


class HealthCheck:
    name = ""


@provider
class DatabaseCheck(HealthCheck):
    name = "database"


@provider
class CacheCheck(HealthCheck):
    name = "cache"


@unit
class Health:
    checks: list[HealthCheck]

    @query(public=True)
    def names(self) -> list[str]:
        return [check.name for check in self.checks]


async def main() -> None:
    async with TestApp(App(Health)) as test:
        print((await test.call("Health.names")).json)   # ["database", "cache"]


asyncio.run(main())
```

## 🌍 Flavors: a fake in dev, the real one in release

`@provider(flavor=...)` uses a provider only in the named flavor. The flavor is
the one in `vector.toml` or `VECTOR_FLAVOR`, read once at start. Providers of
other flavors are never made or opened, and they need nothing.

```python
from collections.abc import AsyncIterator
import asyncio

from vector2 import App, provider, query, unit
from vector2.testing import TestApp


class Payments:
    def charge(self, cents: int) -> str:
        return ""


@provider(flavor="dev")
class FakePayments(Payments):
    def charge(self, cents: int) -> str:
        return f"fake {cents}"


@provider(flavor="release")
async def bank_payments() -> AsyncIterator[Payments]:
    client = Payments()      # a real app opens the bank connection here
    yield client
    # and closes it here, after the app stops


@unit
class Checkout:
    payments: Payments

    @query(public=True)
    def pay(self) -> str:
        return self.payments.charge(500)


async def main() -> None:
    async with TestApp(App(Checkout)) as test:
        print((await test.call("Checkout.pay")).json)   # "fake 500" in dev


asyncio.run(main())
```

Run a release build with `VECTOR_FLAVOR=release`. A flavor with no provider stops
the app, and the error lists the flavors that have one.

## 🧪 Fakes in test classes

In a test class, `name: Fake[Type]` replaces the provider of `Type` for that test. It is the same
`replace=` as above, with the test-class rules. See [Test classes with injection](testing.md#-test-classes-with-injection).

## 🧭 Errors you will see

Each example below stops at start. The `# raises:` line is the error text that
the test checks. The `# flavor:` line, when there is one, sets the flavor.

```python
# raises: Mark a class or function with @provider, or pass provide=[...].
from vector2 import App, unit


class Plain:
    pass


@unit
class Needs:
    plain: Plain


App(Needs)
```

```python
# raises: there is more than one: first at
from vector2 import App, provider, unit


class Pool:
    pass


@provider
def first() -> Pool:
    return Pool()


@provider
def second() -> Pool:
    return Pool()


@unit
class Two:
    pool: Pool


App(Two)
```

```python
# raises: which pool provides
from vector2 import App, provider, query, unit


class Pool:
    pass


@provider
def pool() -> Pool:
    return Pool()


@unit
class Leak:
    @query(public=True)
    def get(self, pool: Pool) -> str:
        return "x"


App(Leak)
```

```python
# raises: says it gives Outbox, but has no send
from typing import Protocol

from vector2 import App, provider, unit


class Outbox(Protocol):
    def send(self) -> str: ...


@provider(gives=Outbox)
class Empty:
    pass


@unit
class Sender:
    outbox: Outbox


App(Sender)
```

```python
# raises: Sender.outbox needs Outbox, but no provider says it gives Outbox.
from typing import Protocol

from vector2 import App, unit


class Outbox(Protocol):
    def send(self) -> str: ...


@unit
class Sender:
    outbox: Outbox


App(Sender)
```

```python
# raises: Ledger.turn needs Turn, which exists only during one request
from vector2 import App, provider, unit


@provider(scope="request")
class Turn:
    pass


@unit
class Ledger:
    turn: Turn


App(Ledger)
```

```python
# raises: Shop.dials needs every Dial, but nothing provides it
from vector2 import App, unit


class Dial:
    pass


@unit
class Shop:
    dials: list[Dial]


App(Shop)
```

```python
# raises: replace=Nobody matches 0 providers of Nobody named 'nobody'
from vector2 import App, provider, unit


@provider(name="nobody")
class Nobody:
    pass


@unit
class Stamp:
    pass


App(Stamp, replace=[Nobody])
```

```python
# raises: there is no provider in the flavor 'uat'
# flavor: uat
from collections.abc import AsyncIterator

from vector2 import App, provider, unit


class Payments:
    pass


@provider(flavor="dev")
class FakePayments(Payments):
    pass


@unit
class Checkout:
    payments: Payments


App(Checkout)
```

## 🔧 Where to see the wiring

`vector explain` lists each provider with the file and line where it is found,
and the units that use it. `vector graph` shows the same links. A provider marked
`flavor=` shows the flavors it is used in.

`App(..., provide=[...])` is still there, for ready values such as a client that
is already made, and for the rare case where a class cannot be marked. Prefer
`@provider`.

## 📋 Hilt, FastAPI and here

| Question | Hilt (Android) | FastAPI | Here |
| --- | --- | --- | --- |
| Say what is needed | `@Inject` field or constructor | `Depends(fn)` in the signature | a typed field or `__init__` parameter |
| Say how to make it | `@Provides` or `@Binds` | the function itself | `@provider`, with `yield` for cleanup |
| How long it lives | `@Singleton`, `@ActivityScoped` | per request, or none | `@provider` (app), `@provider(scope="request")` |
| Two of one type | `@Named` or `@Qualifier` | not supported | `Annotated[T, Named("x")]` |
| Interface | `@Binds` | not supported | `@provider(gives=...)` or a return type |
| All of a kind | `@IntoSet` | not supported | `list[T]` |
| Fake in tests | `@TestInstallIn` | `app.dependency_overrides` | `App(..., replace=[...])` |
| Per build type | build variants, flavors | not supported | `@provider(flavor=...)` |
| When it is checked | at compile time | when a request runs | when the app starts |
| Where a name comes from | the type | the function | the type, never a string |

## 🛑 Rules that do not change

- A client never sends a value that a provider gives. A body parameter of such a
  type stops the app at start. Write `Inject[...]` for it.
- Everything is resolved once, at start. A request does not search for anything.
- Only what something asks for is made. An unused provider is never built.
- A provider is found only in the file that asks and in the file of the type. The
  framework does not scan folders or import modules for you.
