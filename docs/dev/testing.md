# 🧪 Testing

Vector2API tests are normal pytest tests. `vector test` runs them with the right options. Tests that use the database need PostgreSQL.

## 💉 Test classes with injection

A test class says by type what it needs. `api: TestApp` is the running app. `mail: Fake[Mail]` puts a fake in
place of `Mail` for that test only. The framework builds a new app for each test, puts the fakes in, runs the
test and closes the app. This also happens when the test fails or is cancelled. A provider that must clean up
on failure uses `try: yield ... finally: ...`, because the error is raised at `yield`. It is plain pytest: no
plugin is needed.

```python
from collections.abc import AsyncIterator
from typing import Protocol

from vector2 import App, provider, query, unit
from vector2.testing import Fake, TestApp, app_test, cases, expect, unit_test


class Mail(Protocol):
    async def send(self, to: str) -> str: ...


@provider
async def smtp() -> AsyncIterator[Mail]:
    raise RuntimeError("the real mail server must not open in a test")
    yield  # pragma: no cover


@unit
class Orders:
    mail: Mail

    @query(public=True)
    async def receipt(self, product: str) -> str:
        return await self.mail.send(product)


@app_test(App(Orders))
class TestOrders:
    api: TestApp              # the running app, called over HTTP/3
    mail: Fake[Mail]          # replaces Mail in the app, for each test

    async def sends_a_receipt(self):
        self.mail.answer(Mail.send, "sent")           # the answer must have the method's return type
        expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("sent")
        assert len(self.mail.calls(Mail.send)) == 1   # calls are recorded, in order

    @cases(pen=("pen", "sent pen"), cup=("cup", "sent cup"))
    async def answers_each_product(self, product: str, text: str):
        self.mail.answer(Mail.send, text)
        expect(await self.api.call("Orders.receipt", {"product": product})).equals(text)


@unit_test(Orders)
class TestOrdersUnit:
    orders: Orders            # the unit under test: no server, no network
    mail: Fake[Mail]

    async def receipt_is_the_answer(self):
        self.mail.answer(Mail.send, "sent")
        assert await self.orders.receipt("pen") == "sent"
```

Run it with `vector test` or `python -m pytest`. `@cases` gives each case its own test name, such as
`test_answers_each_product[pen]`, so `-k pen` works. A unit test (`@unit_test`) runs one unit with no server:
its field `orders: Orders` is the unit, with its fields filled in from the app.

In a unit test, every provider that the unit needs, also indirectly, and that the test does not declare becomes a strict fake, like NestJS `useMocker`. A call to it without an answer fails the test. To use the real provider, declare it as `prices: Real[Prices]`. A unit test never connects to a database: an undeclared `Db` stops the import and says to write `db: Fake[Db]`.

### Fakes by hand, shared fakes, and fixtures

- **A hand-written fake** (Go style) is a class with `@provider(gives=Mail)`. A field `mail: HandMail` takes that instance. It must be app-wide and take no constructor arguments. See `tests/test_testing_review.py`.
- **Shared fakes** (Hilt `@TestInstallIn`): put the fields in a base class in a `conftest.py` or a shared module, and inherit it: `class TestOrders(SharedMailTests)`. The tests of the base class run too. See `tests/di_review_shared.py`.
- **`@cases` with pytest fixtures**: the cases fill the first parameters, one value each. Fixtures such as `tmp_path` fill the rest.
- **Return types** are checked. `str | None`, `list[str]` and aliases are checked item by item. A method with no return type stops the import. A fake call with arguments that the real method does not take fails the test.
- **Refused at import**: properties, static and class methods, generators, attributes and nested classes; a plain `def test_...` (it must be `async def`); a test class with no tests.
- **An error that the unit catches** still fails the test, with the fake's own message.
- **Database**: an app test that uses `Db` runs only with `vector test --database`, on the test database that it creates. Without it, the test is skipped with `requires vector test --database`. A test class never connects to the database in `vector.toml`.

The class is checked when the module is imported. A wrong field stops the import with the text that says what
to write:

```python
# raises: TestBad.clock: Clock is not a test field. Write clock: Fake[Clock]
from vector2 import App, query, unit
from vector2.testing import app_test, TestApp


class Clock:
    pass


@unit
class Shop:
    @query(public=True)
    def name(self) -> str:
        return "shop"


@app_test(App(Shop))
class TestBad:
    api: TestApp
    clock: Clock
```

```python
# raises: TestBad.pool: nothing in the app gives Pool. Remove the field, or add a @provider for Pool.
from vector2 import App, query, unit
from vector2.testing import Fake, app_test


class Pool:
    pass


@unit
class Shop:
    @query(public=True)
    def name(self) -> str:
        return "shop"


@app_test(App(Shop))
class TestBad:
    pool: Fake[Pool]
```

```python
# raises: TestApp needs @app_test.
from vector2 import App, query, unit
from vector2.testing import TestApp, unit_test


@unit
class Shop:
    @query(public=True)
    def name(self) -> str:
        return "shop"


@unit_test(Shop)
class TestBad:
    shop: Shop
    api: TestApp
```

| Error | When | What to do |
| --- | --- | --- |
| `... is not a test field` | a field is not `TestApp`, the unit, `Fake[T]`, `Real[T]` or a hand-written fake class | write `Fake[T]` or `Real[T]`, or a hand-written fake class |
| `... nothing in the app gives T` | no provider of T | add a `@provider`, or remove the field |
| `... N providers give T: names` | more than one provider of T | name the one: `Annotated[T, Named("x")]` |
| `... nothing in the app asks for T` | a unit does not need T | remove the field |
| `... is per request` | a request-scoped provider, as a fake or a real part | make it app-wide |
| `... is a property` (or an attribute, static method, class method, generator, nested class) | a member that a fake does not take | make it a plain method |
| `... has no return type` | the answer cannot be checked | add the return type, such as `-> str` |
| `... cannot check the return type` | a type that is not a plain class, union or container | use a plain type |
| `... needs Db. Write x: Fake[Db]` | a unit test uses `Db` with no fake | write the fake |
| `TestApp needs @app_test` | `TestApp` in a unit test | declare the unit as a field instead |
| `... must be async def` | a test is a plain `def` | make it `async def` |
| `... has no tests` | a test class with no `test_` method | add a test |
| `... must start with Test` | the class name does not start with `Test` | rename the class |
| `Fake[T] has no method x` | `answer` or `calls` got a method that T does not have | use a method of T |
| `Fake[T].answer(...): m returns int, not str` | the answer has the wrong type | answer with the return type |
| `T.m got arguments the real method does not take` | a fake call with the wrong arguments | match the real signature |
| `Fake[T] has no answer for T.m` | the app called a method that must return a value | call `answer` first |

The last one fails the test, even when the app caught the error and returned a 500. It is raised at the end
of the test, so the message is the one you see.

| Question | Android Hilt | NestJS | Go | Here |
| --- | --- | --- | --- | --- |
| Test fields | `@Inject` fields of the test class | `Test.createTestingModule` | a table of named cases | typed fields of the class |
| Fake for one test | `@BindValue` | `overrideProvider(...)` | a hand-written fake | `Fake[T]` field, or a hand-written fake class |
| Fake for a folder | `@TestInstallIn` | a shared module | a shared test helper | a base class with the fields, which the test classes inherit |
| Missing fake | a compile error | `useMocker` makes an automatic mock | a compile error | a strict fake in a unit test; a clear error at import in an app test |
| Cleanup | `@After` | `afterEach` | `t.Cleanup` | `yield` in the provider; use `try/finally` for failures |
| New graph per test | yes | yes | yes | yes |

## ▶️ Run

```sh
vector test                          # tests/ (all)
vector test tests/test_orders.py
vector test --integration            # only tests marked integration
vector test --database --jobs 4      # fresh PostgreSQL cluster, 4 workers
vector test --coverage --watch       # coverage, repeat on change
```

Plain pytest also works: `python -m pytest`.

## 🏷️ Marks

`vector test` knows four marks (`MARKERS` in `python/vector2/cli/test_command.py`):

| Mark | Flag |
| --- | --- |
| `integration` | `--integration` |
| `contract` | `--contract` |
| `security` | `--security` |
| `performance` | `--performance` |

## 🌐 Test the app over HTTP

`vector2.testing.TestApp` starts your `App` on a temporary loopback port with a local certificate, and calls it over HTTP/3. Each call goes through the same checks as a real request.

```python
import pytest

from orders import app
from vector2.testing import TestApp, expect, scenario


@pytest.mark.integration
@scenario
async def ordering_a_product():
    async with TestApp(app) as client:
        response = await client.call("Orders.create", token="demo", data={
            "customer": "Example",
            "lines": [{"product": "Keyboard", "quantity": 2, "price": "25.00"}],
        })
        expect(response).success()
        order = response.json
        expect(await client.call("Orders.one", {"id": order["id"]}, token="other")).failure(404, "E_NOT_FOUND")
        expect(await client.call("Orders.one", {"id": order["id"]})).failure(401, "E_UNAUTHORIZED")
```

This is the example from `examples/test_orders_scenario.py`. Run it with `vector test examples/test_orders_scenario.py`.

| Helper | Meaning |
| --- | --- |
| `TestApp(app)` | Async context manager. `call(operation, arguments, token=..., data=...)` returns a `Reply`. |
| `TestApp.run_due_jobs(max_jobs=...)` | Run the jobs that are due now. |
| `TestApp.published_events()` | Events published during the test. |
| `TestApp.advance_jobs(by)`, `advance_cache(by)`, `clear_cache()` | Move time for jobs and cache. |
| `expect(reply)` | Checks: `.success()`, `.failure(status, code)`, `.equals(value)`. Each returns the expectation, so you can chain. |
| `@scenario` | Turns an async function into a test. |
| `Reply.json` | The body as Python data. |

Pass `provide=[...]` to `App` to replace a dependency in tests, for example a fake `Store` or `Shop("EUR")` settings.

## 🗄️ Database fixtures

`tests/conftest.py` gives:

| Fixture | Meaning |
| --- | --- |
| `database` | An empty PostgreSQL database for one test. Uses the `postgres` session fixture. |
| `postgres` | A PostgreSQL server for the whole run. |
| `replica` | A primary and a standby, for replication tests. |
| `tls` | Certificates for HTTP/3 tests. |

Run them with `vector test --database`, which provisions a fresh cluster. The repository also has `tests/postgres.sh` and `tests/replica.sh`; read them before you run them.

## 📊 What the repository tests

The `tests/` folder has the framework's own tests: unit tests, PostgreSQL tests (`test_repo.py`, `test_audit.py`), protocol tests (`test_a2a.py`, `test_agui.py`, `test_cloudevents.py`, `test_ogc_features.py`), storage tests (`test_storage_*.py`), job tests (`test_jobs.py`, `test_job_*.py`), and Guard tests (`test_guard*.py`). The `bench_*.py` files are benchmarks, not correctness tests.

> [!TIP]
> A test that needs a feature only runs when its extra is installed. Use `uv sync --extra <name>` first.
