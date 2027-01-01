# Handlers

A handler is a method of a unit. The decorator says how it is called.

## Units and paths

A unit is a class with `@unit`. Its path comes from its name in lower case, with
dashes: `Orders` is `/orders`, `OrderItems` is `/order-items`. `@unit(path="/")`
sets the path yourself. The method name is the last part of the path: `recent`
in `Orders` is `/orders/recent`. A `path=` on the method replaces that part.

| Decorator | Method | Use it for |
| --- | --- | --- |
| `@query` | GET | A read. |
| `@command` | POST | A write. `method="PUT"`, `"PATCH"` or `"DELETE"` for others. |
| `@stream` | GET | An `async def` with `yield`. Items go out one by one. |

Use `async def` when the method waits. A plain `def` must return quickly,
because it holds up the other requests.

The status, headers and wrapper of an answer, and the errors a route may raise,
stand in the decorator: see [answers](answers.md).

```python
from collections.abc import AsyncIterator
from dataclasses import dataclass

from vector2 import App, Caller, NotFound, command, query, stream, unit


@dataclass
class Order:
    id: int
    item: str


@dataclass
class NewOrder:
    item: str


ORDERS: dict[int, Order] = {1: Order(1, "pen")}


@unit
class Orders:
    @query(public=True)
    def recent(self) -> list[Order]:
        return list(ORDERS.values())

    @query(path="/{id}", public=True)
    def get(self, id: int) -> Order:
        if id not in ORDERS:
            raise NotFound(f"there is no order {id}")
        return ORDERS[id]

    @command(public=True)
    def add(self, new: NewOrder) -> Order:
        order = Order(len(ORDERS) + 1, new.item)
        ORDERS[order.id] = order
        return order

    @stream(public=True)
    async def watch(self) -> AsyncIterator[Order]:
        for order in list(ORDERS.values()):
            yield order


@unit
class Reports:
    @query(allow="reports.read")
    def total(self, caller: Caller) -> int:
        return len(ORDERS)


app = App(Orders, Reports, tokens={"dev-token": Caller("shop", "ann", ("reports.read",))})
```

```http
GET /orders/recent -> 200 [{"id":1,"item":"pen"}]
GET /orders/1 -> 200 {"id":1,"item":"pen"}
GET /orders/9 -> 404 {"error":{"code":"E_NOT_FOUND","message":"there is no order 9"}}
GET /orders/abc -> 422
POST /orders/add {"item":"cup"} -> 200 {"id":2,"item":"cup"}
GET /orders/watch -> 200
GET /reports/total -> 401
```

- `get` takes `{id}` from the path. A parameter that is not in the path comes
  from the query string, such as `?limit=5` for `limit: int = 20`.
- `add` takes one dataclass parameter, read from the JSON body. Send
  `Content-Type: application/json`, or get 415.
- A dataclass or list parameter on a `@query` is read from a JSON body and the
  method is QUERY. Use it for a search that is too long for a URL. With
  `Query()` it is read from the query: see [where a value comes
  from](#where-a-value-comes-from).
- A stream answers with one JSON value per line. With `Accept:
  text/event-stream` it answers with server-sent events.
- A fixed path wins over `{id}`: `/orders/watch` is the stream, not `get`.

## Where a value comes from

| Written | The value comes from |
| --- | --- |
| `id: int` with `{id}` in the path | the path |
| `limit: int = 20` | the query: `?limit=5` |
| `tag: Annotated[list[str], Query()]` | the query, repeated: `?tag=a&tag=b` |
| `filters: Annotated[TaskFilter, Query()]` | the query, one name for each field of the dataclass |
| `shop: Annotated[str, Header("X-Shop")]` | the header `X-Shop` |
| `theme: Annotated[str, Cookie("theme")] = "light"` | the cookie `theme` |
| `new: NewOrder`, `tags: list[str]` (no `Query()`) | the JSON body |
| `caller: Caller` | the verified token |
| `client: ClientAddress`, `language: Language`, `last: LastEventId` | the connection and its headers |
| `cart: Inject[Cart]` | a provider of the app, never the client |

Everything from the client is checked in Rust before the method runs, and a
route answered without Python checks and hands it on the same way.

```python
from dataclasses import dataclass, field
from typing import Annotated, Literal

from vector2 import App, Cookie, Header, MinLen, Query, Range, query, unit


@dataclass
class TaskFilter:
    state: Literal["open", "done"] = "open"
    owner: Annotated[str, MinLen(2)] | None = None
    size: Annotated[int, Range(1, 100)] = 20
    label: list[str] = field(default_factory=list)


@unit
class Tasks:
    @query(public=True)
    def find(
        self,
        filters: Annotated[TaskFilter, Query()],
        shop: Annotated[str, Header("X-Shop")],
        theme: Annotated[Literal["light", "dark"], Cookie("theme")] = "light",
    ) -> list[str]:
        return [shop, theme, filters.state, *filters.label]


app = App(Tasks)
```

```http
GET /tasks/find?label=a&label=b -> 422
```

(`X-Shop` is missing there.)

### Headers and cookies

- The same types, rules, defaults and `| None` (with `= None`) as a query value.
- `Header()` without a name takes it from the parameter: `user_agent` is
  `User-Agent`. Header names are not case sensitive; cookie names are.
- `list[str]` takes a header each time it is sent, at most 100. A line with
  commas stays one value. A cookie has one value; quotes around it are removed,
  and nothing else is decoded.
- A header or cookie that is sent twice where one value is taken is a 422, rule
  `duplicate`. Problems say `"in": "header"` or `"in": "cookie"`.
- A `@query` that reads them answers with `Vary`, so a cache does not give one
  shop the answer of another.
- They are part of what `once=True` compares, of what `share=True` joins, and of
  what a `@cached` function behind the route gets as arguments.
- With `[cors]` and no `headers =` there, the declared headers are allowed in a
  preflight. With `headers =`, add them to your list.
- A guard and an around see them as `call.headers["X-Shop"]` and
  `call.cookies["theme"]`, only those that the route declares.
- Some names are refused at the start, each with the word to use instead:
  `Authorization`, `Cookie`, `DPoP`, `Idempotency-Key`, `Last-Event-ID`, the
  forwarding headers, `If-None-Match`, `Accept-Language`, the headers of the body
  and of the connection, cookies that start with `__Host-` or `__Secure-`, and
  `[security] session_cookie`.

### Lists and filter classes in the query

- Without `Query()` a list or a dataclass on a `@query` is the JSON body and the
  method is QUERY. With it, the values are in the query and the method is GET.
- A list has at most 100 items; `MaxLen` may say fewer. Without a default it is
  required; `= []`, `= ()` or `| None = None` make it optional.
- The fields of a filter class are single values or lists, with their own rules
  and defaults. `__post_init__` checks several fields together (422).
- A query string has at most 1024 bytes, which also limits a list.

### In tests and on the command line

`client.get(path, headers={"X-Shop": "tea"}, cookies={"theme": "dark"})`, and
`client.call` takes them by the names of the parameters. A list value sends the
header once for each item. `vector2 call GET /tasks/find --header "X-Shop: tea"
--cookie theme=dark`. With the name of a handler, `key=value` goes into the path
or the query, under the name outside; a header or a cookie needs its option.

## Once: a request that may be sent again

When the network breaks, a client cannot know whether its order arrived, so it sends the
same one twice. With `once=True` the second gets the answer of the first, and nothing runs
again:

```python
@command(once=True, allow="orders:write")
async def place(self, new: NewOrder) -> Order:
    return await self.create(new.item)
```

A client sends `Idempotency-Key: <1 to 255 visible ASCII characters>` (a lower
upper end: `[limits] once_key`). The command then runs once for that key:

| What comes | Answer |
| --- | --- |
| The first request with a key | Runs, and its answer is stored. |
| The same key and the same request | The first answer again, byte for byte. The handler, its rules and arounds do not run, and no event is sent. Guards and providers run as for every request. |
| The same key with another path, query or body | 422 `E_IDEMPOTENCY_KEY`. |
| No key | Runs, as without `once`. |
| A key that is empty, too long or not ASCII | 400. |

In a JSON body, spaces and the order of names do not count.

- **A key belongs to one caller (tenant and user) and one route.** The same text
  from another user is another key. `allow=` and the guards are asked for every
  request, also for a repeated one.
- **The key is saved with the writes.** It is a row in the database of the
  command, written first, in the same transaction. A second request at the same
  time waits for the first one. A command that fails, or a client that leaves,
  leaves no row, so the key is free. If the answer of a commit is lost, send the
  same request again: it gives the stored answer or runs.
- The command needs **exactly one database**: PostgreSQL, SQLite or MySQL.
  MongoDB and Neo4j are refused at the start. A call that uses a second database,
  and a `@command` of a contract, are refused while it runs.
- Calls of outside systems (mail, a payment provider) are not in the
  transaction. Send a durable event for them.
- Rows end after `[limits] once_hours` (24). An answer larger than
  `once_answer_bytes` is a 413, and nothing is saved.
- The table is `vector2_idempotency_keys`: `vector2 migrate` makes it, and
  `userdata` exports and erases its rows. A served app removes old rows of every
  tenant in small parts, every ten minutes; one worker does it at a time.

Refused at the start: `once=True` with `public=True`, on a route with a step of a
module (such as `@paid`), or when the command reaches no database or two.

## Public and private

Every route is closed until you say who may call it. To let somebody in without a token,
open that one method:

`public=True` needs no caller. Without it, a caller must send a bearer token,
and the answer without one is 401. `allow="reports.read"` also asks for a
permission: a caller without it gets 403. The handler gets the caller by asking
for the type: `caller: Caller`.

Callers come from `tokens=` in `App`. That works in `dev` only. Outside `dev`
the app refuses to start with fixed tokens:

```text
error: Remove the fixed tokens. They are for dev only.
```

A private route with no tokens stops the app too:

```text
error: Vault.secret needs a known caller, but the app has no tokens. Pass tokens in dev, or set public=True on it.
```

## Errors

Raise a `VectorError` subclass. Its message goes to the client, with the status:
`Invalid` 422 `E_VALIDATION`, `Forbidden` 403, `NotFound` 404, `Conflict` 409,
`Unavailable` 503. Any other exception gives 500 `E_INTERNAL` with the text
`internal error` and an `X-Request-Id`; the traceback goes to the log, not to the
client, with the same id. A method marked `@on_error` answers an exception of
your choice instead. See [errors.md](errors.md).

The engine has its own codes: 400 `E_BAD_REQUEST` (the request cannot be read), 401 `E_UNAUTHORIZED`, 404 `E_NOT_FOUND` for a path
with no route, 405 `E_METHOD`, 413 `E_TOO_LARGE` (body over `max_body_bytes`),
415 `E_MEDIA_TYPE` (no JSON content type).

The body is one shape:

```json
{"error":{"code":"E_NOT_FOUND","message":"there is no order 9"}}
```

With `errors = "problem"` in `[server]` it is RFC 9457 (`application/problem+json`).
A body that breaks a type rule is a 422 with `fields`. All codes and rules: [errors.md](errors.md).

Back to [start.md](start.md).

## A route that only hands on

A route whose whole body (a docstring may stand before it) is `return await self.a.b(...)` costs no Python. The engine follows such layers, at most 8, to the `@db` method, and answers the route itself. Permission, rate, deadline and errors stay the same.

This holds for a `@query` and for a `@command`. A command runs as that one plan in a transaction of its own, and the audit log names the caller. `caller.user_id` may be handed on:

```python
@command(allow="tasks:write")
async def finish(self, id: int, version: int, caller: Caller) -> Task:
    return await self.tasks.finish(id, version, caller.user_id)
```

One difference: when the database cannot finish a run now (two writers got in each other's way), a command without Python starts again, at most twice. Through Python it answers 503.

Rules that belong to the write stand in the `@db` function, as `check(...)`. A check that compares a row that another request may change needs `get(..., lock=True)`: without it two requests at once can both pass, with or without Python.

Python runs when anything more happens on the way:

- a parameter is not handed on, is handed on twice, or a constant or an expression is passed;
- a type or the answer's type differs between two layers, or the answer's class has `__post_init__`;
- a decorator, a guard, a rule, `once=True` or an injected parameter;
- anything of a `Caller` but its `user_id` is used, such as `caller.tenant` or the whole `caller`;
- a `@query` reaches a `@db` method that writes (Python refuses it), or a write is reached behind a contract;
- a contract in the flavor `dev`, which copies and checks each value, or a call to another service;
- an object or method that was replaced on the instance.

`vector2 explain` says for each route `without Python` or `through Python:` and the reason.
