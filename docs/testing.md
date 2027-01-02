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

A test calls a handler without starting the server and without a port.

- `client.call(Unit.method, ...)` takes what the parameters of the route take and
  gives the answer as the method says it returns it: dataclasses, models, lists,
  dates and so on. A union of two classes cannot be built; call by path then. A
  refusal is raised: `Unauthorized`, `Forbidden`, `Invalid` and the others of
  `vector2.errors`.
- `client.get`, `post`, `put`, `patch`, `delete` call by path and give a
  `Response`: `status`, `body`, `json`, `error`. A refusal is not raised. The
  body is `json=`, an object of the class or plain data, and goes to the one
  required object or list parameter of the route. When that is not certain, use
  `client.call`.

  ```python
  reply = client.post("/orders", json=NewOrder("tea"), caller=ada)
  assert reply.status == 201 and reply.json["item"] == "tea"
  ```
- `caller(user, tenant="test", allow=[...])` is a caller made by hand. Without
  `caller=` the call is anonymous. It may do only what `allow` names: in an app
  with roles, list the role and the permissions that it should give. Modules see
  such a caller as a limited credential, like an API key.

A call does not go over HTTP. `headers=` and `cookies=` of `client.get` and the
others send those that the route declares with `Header()` and `Cookie()`, checked
as from outside; another name is refused, except `cookie` and `origin`, which
every route gets. A web path of a module, such as `/mcp`, gets every header.
`authorization` is refused: say who asks with `caller=`.

The answer has the headers too: `response.header("set-cookie")` gives each value.
The client keeps no cookies, so send one back yourself:

```python
async def test_the_cart_keeps_an_item():
    async with Client(app) as client:
        first = await client.post("/shop/add/7")
        cookie = first.header("set-cookie")[0].split(";")[0]
        assert (await client.get("/shop/see", headers={"cookie": cookie})).json == [7]
```

There is no CORS, `Origin` check of a cookie, client address or idempotency key,
and no token is verified. Test those against a server: `async with
app.serve(port=0)`. Streams and sessions cannot be called. The app starts as
always: with closed routes it needs its auth module or `tokens=`.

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

## Databases

Every database of the app must be marked for tests: the word `test` in the name
(`app_test`, `test-app.db`), or `:memory:`. Otherwise the client refuses to
start the app. An app made with `config=` is refused, because its databases
cannot be checked.

With `fresh=True`, the default, each client starts with empty databases:

- **SQLite**: the files are removed and made again, with the tables of the models
  and modules. Your migrations are not run. Test runs in several processes at
  once (such as `pytest -n`) share the file and remove it under each other: use
  `:memory:`, or one process.
- **PostgreSQL**: for each entry a database `NAME_v2t_<random>` is made on the
  same server, with the tables, and dropped at the end, also when the test fails
  or is cancelled. Tests that run side by side (in their own processes) do not
  see each other. The user needs the right to create databases
  (`ALTER ROLE app CREATEDB`); `migrate_user` is used when the entry has one. A
  leftover of a killed run is dropped by a later run after a day. Read copies
  (`replicas`) are not used. Making one takes about a tenth of a second.
- **MySQL, MongoDB, Neo4j** are checked but not made new: what one test writes,
  the next one sees.

`fresh=False` keeps the files and uses the database of your settings.

A form is sent with `form=` and `files=`, see [forms](forms.md#trying-and-testing), and a body of
any type to a [`@raw` route](raw.md) with `content=` and `content_type=`.

## What was sent

While a client runs, nothing leaves the computer. A mail is checked and built and
then kept, also from a `Mailer()` that your code makes itself. An SMS or a push of
`notify` is kept. A call of `vector2.http` gets the answer that the test gives.

```python
from vector2.testing import Client, Reply

async with Client(app) as client:
    await client.answer("GET", "https://api.example.org/v1/latest", Reply(json=Rates("eur", 7)))
    await client.call(Orders.place, Order("tea"), caller=ada)

    assert [one.to for one in await client.sent.mails()] == [("ada@example.com",)]
    assert (await client.sent.calls())[0].status == 200
    assert [one.name for one in await client.sent.events()] == ["Placed"]
```

- `answer` takes the whole address. `Reply(json=..., status=..., body=...)`. A call
  without an answer fails with `Unavailable`; the text is the line to write.
- `sent.mails()`, `.calls()`, `.jobs()`, `.messages()` and `.events()` give typed
  classes, also in a test that is not `async` (`client.mails()`).
- `messages()` and the webhooks go out through jobs of their module, which run on
  their own: give them a moment.

Every other module that changes something on another computer (webhooks,
payments, AI models, storage) is stopped: a POST, PUT, PATCH or DELETE that would
leave this computer fails. A GET or HEAD still goes, so that sign-in keys can be
read at the start. Brokers (NATS, Kafka, Redis, MQTT), `remote` services and a
library of your own are not held back: point them at this computer.

A client has files and cache keys of its own. The folder of `local` storage is a
temporary one, removed when the client ends, and the keys of `[cache]` get a
prefix of the run, such as `shop-test-1a2b3c4d5e6f7081`. Only those are removed.
What the app stored is not read and not touched.

## Jobs

In a client no job runs on its own, and no schedule. The test says when:

```python
await client.call(Orders.place, Order("tea"), caller=ada)
waiting = await client.sent.jobs()
assert waiting[0].name == "Orders.pack"
assert waiting[0].argument(Orders.pack, "order") == Order("tea")
await client.run_jobs()
```

`run_jobs` runs what is due now, one after the other, also the jobs that these
put in, and the schedules that are due. It gives a `JobRun` for each. When one
does not end well it raises `JobFailed` with the class of its error; the text
and the traceback are in the log, as for every job.

## The clock

```python
from vector2.clock import Clock

@unit
class Orders:
    clock: Clock          # self.clock.now() and .today(), UTC

async with Client(app) as client:
    await client.call(Orders.place, Order("tea"), caller=ada)
    client.clock.move(days=3)                      # or hours=, minutes=, seconds=
    client.clock.set(datetime(2030, 1, 1, tzinfo=UTC))
    await client.run_jobs()
```

The clock runs on from where the test put it, and is the real one again after the
client. There is one clock for the process. It moves:

- `Clock`, `now()` fields and the database clock of SQLite;
- the due time and the retries of jobs, their schedules;
- the ends of tokens, sessions, API keys and other `login` times;
- `@cached` answers, idempotency keys, storage links, the day of an AI quota.

It does not move:

- `datetime.now()` and `time.time()` in your own code: read `Clock`;
- `now()` and the database clock **inside PostgreSQL and MySQL**. There a delayed
  job, a retry and a lock lease do not end by `client.clock` (schedules and
  `now()` fields that the app writes do);
- time limits and waiting: sockets, timeouts, rates, leases of running jobs;
- how old loaded roles and sign-in keys may be.

## pytest

Pytest discovers the plugin from the installed testing wheel.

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

**On Windows**, the loop that Python takes by itself does not work with the engine, and an
`async` test stops with a message that says so. With pytest-asyncio 1.4 or newer, choose the
other one:

```python
# conftest.py
import asyncio


def pytest_asyncio_loop_factories(config, item):
    return {"asyncio": asyncio.SelectorEventLoop}
```

The fixture `client`, `vector2 dev` and `vector2 run` choose the right one themselves.
