# Testing an app

The module `testing` runs your app inside the test process: no port, no network.
A test calls routes, and each call passes the engine as a request does: who may
enter, rates, guards, validation and the response model.

```toml
# vector.toml
[modules]
use = ["db", "sqlite", "testing"]

[db]
kind = "sqlite"
name = "app.db"

[flavors.dev.db]
name = "app_test.db"

# The module never opens in release, so take it out there.
[flavors.release.modules]
use = ["db", "sqlite"]
```

```python
from vector2.testing import Client, caller

async with Client(app) as client:
    order = await client.call(Orders.place, Order("tea"), caller=caller("ada", allow=["orders:write"]))
    reply = await client.get(f"/orders/{order.id}")
    assert reply.status == 401
```

## Calls

- `client.call(Unit.method, ...)` takes what the parameters of the route take and
  gives the answer as the method says it returns it: dataclasses, models, lists,
  dates and so on. A union of two classes cannot be built; call by path then. A
  refusal is raised: `Unauthorized`, `Forbidden`, `Invalid` and the others of
  `vector2.errors`.
- `client.get`, `post`, `put`, `patch`, `delete` call by path and give a
  `Response`: `status`, `body`, `json`, `error`. A refusal is not raised. The
  body goes to the one required object or list parameter of the route. When that
  is not certain, use `client.call`.
- `caller(user, tenant="test", allow=[...])` is a caller made by hand. Without
  `caller=` the call is anonymous. It may do only what `allow` names: in an app
  with roles, list the role and the permissions that it should give. Modules see
  such a caller as a limited credential, like an API key.

A call does not go over HTTP. There are no headers, cookies, CORS, client address
or idempotency keys, and no token is verified. Test those against a server:
`async with app.serve(port=0)`. Streams and sessions cannot be called. The app
starts as always: with closed routes it needs its auth module or `tokens=`.

## Fakes

`App(..., replace=[Fake])` puts a fake in the place of a provider. Give the client
a function that makes the app:

```python
def make(**more):
    return App(Orders, **more)


async def test_the_clock():
    async with Client(make, replace=[FakeClock]) as client:
        ...
```

Mail that your code sends through an injected `Mailer` can be kept this way. A
`Mailer()` that your code makes itself is not replaced and really sends.

## Databases

Every database of the app must be marked for tests: the word `test` in the name
(`app_test`, `test-app.db`), or `:memory:`. Otherwise the client refuses to
start the app. An app made with `config=` is refused, because its databases
cannot be checked.

SQLite files are removed and made again at each start of the client, with the
tables of the models and modules (`vector2 db create`), not by running your
migrations. Give `fresh=False` to keep them. PostgreSQL, MySQL, MongoDB and Neo4j databases are checked, but not made
new: what one test writes, the next one sees.

## What was sent

```python
await client.call(Orders.place, Order("tea"), caller=ada)
assert [one.name for one in await client.sent.events()] == ["Placed"]
```

`client.sent.events()` gives the stored events of this client, of all tenants. It
needs the module `events`. In a test that is not `async`: `client.events()`.
Mails, jobs and calls to other servers cannot be read back.

## pytest

```python
# conftest.py
pytest_plugins = ["vector2.testing.plugin"]
```

```toml
# pyproject.toml
[tool.pytest.ini_options]
vector2_app = "main:app"     # or a function that makes the app
```

```python
def test_orders_need_a_caller(client):
    assert client.get("/orders").status == 401
```

The fixture `client` is for plain test functions. In an `async` test, use
`async with Client(app)`.
