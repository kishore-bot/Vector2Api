# Errors

Every error has one shape:

```json
{"error":{"code":"E_NOT_FOUND","message":"there is no order 9"}}
```

With `errors = "problem"` in `[server]` it is RFC 9457
(`application/problem+json`), with `code`, for wrong input `fields`, and
`details` when the error has them. A dataclass that an `@on_error` method gives
goes out as it is.

## All codes

| Status | `code` | Who answers it, and when |
| --- | --- | --- |
| 400 | `E_BAD_REQUEST` | The request cannot be read: not JSON, not UTF-8, a broken head or query string, a bad `Idempotency-Key`. |
| 401 | `E_UNAUTHORIZED` | No caller, or a token that does not count. `Unauthorized`. A login too old for `fresh=` says `insufficient_user_authentication` ([login.md](login.md)). |
| 403 | `E_FORBIDDEN` | The caller may not do this. `Forbidden`. |
| 404 | `E_NOT_FOUND` | No route, or `NotFound`. |
| 405 | `E_METHOD` | The path does not support the method. |
| 408 | `E_TIMEOUT` | The request took too long to arrive. |
| 409 | `E_CONFLICT` | `Conflict`: the request clashes with the current state. |
| 413 | `E_TOO_LARGE` | The body is larger than `max_body_bytes`. `TooLarge`. |
| 415 | `E_MEDIA_TYPE` | The body is not sent as `application/json`, or a [form](forms.md) not as one. |
| 422 | `E_VALIDATION` | The request was read and a value breaks a type or a rule. `Invalid`. |
| 422 | `E_IDEMPOTENCY_KEY` | The `Idempotency-Key` belongs to another request. `KeyReused`. |
| 429 | `E_RATE_LIMIT` | Too many requests. `RateLimited`. |
| 500 | `E_INTERNAL` | A fault of the app. The reason is in the log, never in the answer; `X-Request-Id` names the line. |
| 502 | `E_UNCERTAIN` | Nobody knows whether it was done. `Uncertain`. |
| 503 | `E_OVERLOAD`, `E_UNAVAILABLE`, `E_POOL_TIMEOUT`, `E_DATABASE_DOWN`, `E_ROLES_UNKNOWN` | Try again later: `Retry-After: 1`, unless your `Unavailable` says another time in `headers=`. |
| 504 | `E_DEADLINE` | The answer took too long. `DeadlineExceeded`. |

A module may add codes of its own, such as `E_PAYMENT_INVALID`. Its page lists
them. Some protocols keep their own statuses: MCP, A2A, GraphQL, OGC, WebDAV,
tus and x402 answer as their standard says.

## 400 or 422

400 says that the engine could not read the request. 422 says that it read it,
and that a value is wrong. A client can fix a 422 by changing the values that
`fields` names.

```http
POST /users/create {"name":                      -> 400 E_BAD_REQUEST   (not JSON)
POST /users/create {"name":"","age":200}         -> 422 E_VALIDATION
GET  /users/list?limit                           -> 400 E_BAD_REQUEST   (not name=value)
GET  /users/list?limit=abc                       -> 422 E_VALIDATION
```

The same holds on every way in: routes with and without Python, routes of
modules, calls of one route by another, agents and tools.

## Your own code from a `check` in the database

A `check(...)` of a `@db` function may raise a class of your own:

```python
from vector2.errors import VectorError


class OutOfStock(VectorError):
    """There is none left."""

    status = 409
    code = "E_OUT_OF_STOCK"
```

`check(item.left > 0, OutOfStock("none left"))` answers 409 with that code and
text, with and without Python, and rolls the transaction back. In Python the
same error is raised, so `except OutOfStock` and `@on_error(OutOfStock)` work.
Name it in `errors=[OutOfStock]` for the OpenAPI document. The status, code and
text are read once at the start: a `check` takes no `headers` and no `details`.

## `fields`: every problem at once

```json
{"error":{"code":"E_VALIDATION","message":"the request is not valid","fields":[
 {"in":"body","field":"name","rule":"min_length","limit":1,"message":"must have at least 1 character"},
 {"in":"body","field":"age","rule":"max","limit":150,"message":"must be at most 150"}]}}
```

`in` is `body`, `path`, `query`, `header`, `cookie` or `form` ([forms](forms.md)).
`rule` is a short fixed name, so a
website can show its own words. `limit` is there when a number belongs to the
rule.

| `rule` | When |
| --- | --- |
| `required` | It is missing. |
| `unknown` | The route has no such field or parameter. |
| `duplicate` | It was sent twice. |
| `type` | Another kind of value, or `null`. |
| `min_length`, `max_length` | Characters of a text. `limit`. |
| `min_items`, `max_items` | Items of a list. `limit`. |
| `min_bytes`, `max_bytes` | Bytes. `limit`. |
| `min`, `max` | A number. `limit`. |
| `pattern`, `email`, `url` | The text has another form. |
| `one_of` | Not one of the allowed values. |
| `date`, `datetime`, `uuid`, `decimal`, `base64` | Not written that way. |
| `check` | `__post_init__` of a body class or of a filter class of the query refused ([types](types.md#a-check-over-several-fields)). |
| `json`, `form`, `head` | The request cannot be read. These are 400. |

The path, the query string, the headers and the cookies are checked first, together. The body is checked
when they fit. So one answer has all problems of the address, or all problems of
the body.

## Words in the language of the client

With the module [languages](languages.md), declare a key for a rule and write it
in each catalog. `{limit}` is the number of the rule.

```toml
keys = ["error.E_VALIDATION", "error.rule.min_length(limit)", "error.rule.required"]
```

```toml
[error.rule]
min_length = "Mindestens {limit} Zeichen"
required = "Fehlt"
```

A rule without a translation keeps the English message.

## What is not sent back

FastAPI sends the refused `input` and `body` back. Vector2API never does: a
password or a token in the request would come back in an answer, and from there
into logs of proxies and browsers. A message names the field and the rule, not
the value. The name of an unknown field is repeated, cut to 64 bytes.

## Your own errors

An error that the client may see is a subclass of `VectorError` or of one of its
kinds. Give it a status and a code of your own:

```python
from dataclasses import dataclass

from vector2 import Conflict, NotFound


@dataclass
class Stock:
    left: int


class SoldOut(Conflict):
    code = "E_SOLD_OUT"


raise SoldOut("sold out", details=Stock(left=0), headers={"Retry-After": "60"})
```

```http
409 Retry-After: 60
{"error":{"code":"E_SOLD_OUT","message":"sold out","details":{"left":0}}}
```

`details` is an object of a dataclass of your own. `headers` are checked: a name
or value with a character that a header may not have is refused, and so are the
headers that the engine writes itself (`Content-Length`, `Content-Type`,
`Connection`, `Set-Cookie`, `Cookie`, `Host`, `Date`, `Sec-...` and the others of
the connection).

A wrong class stops the start: a status outside 400 to 599, a code that is not
`E_` and capitals, digits or `_`, or a code of the table above with another
status.

## Errors that become answers: `@on_error`

`@on_error` marks a method of a `@service` or `@unit` that answers an error of a
route. It is injected like any other method.

```python
from vector2 import App, Call, Caller, Inject, Unavailable, VectorError, on_error, provider, query, service, unit


class PaymentDown(Exception):
    pass


@service
class Alerts:
    def __init__(self) -> None:
        self.told: list[str] = []


@provider(scope="request")
class Audit:
    def __init__(self, alerts: Alerts) -> None:
        self.alerts = alerts


@service
class Faults:
    alerts: Alerts

    @on_error(PaymentDown)
    async def payment(self, error: PaymentDown, call: Call, log: Inject[Audit],
                      caller: Caller | None) -> VectorError:
        log.alerts.told.append(call.handler)
        return Unavailable("Paying does not work right now.", headers={"Retry-After": "30"})


@unit
class Shop:
    @query(public=True)
    def pay(self) -> str:
        raise PaymentDown("no bank")


app = App(Shop, provide=[Faults])
```

```http
GET /shop/pay -> 503 {"error":{"code":"E_UNAVAILABLE","message":"Paying does not work right now."}}
```

The method takes the error first, then by type what it needs: `call: Call` (the
handler, the method, the path, the caller), `caller: Caller | None` and values as
`Inject[...]`. A parameter of type `Caller` stops the start, as does anything
injected that needs a caller: an error can happen without one.

It gives back a `VectorError`. With `status=` it may give a dataclass of your own,
which is the whole body:

```python
@on_error(KeyError, status=418)
async def key(self, error: KeyError) -> Own:
    return Own("no such key")
```

Where it counts:

- Name its class in `App(..., provide=[Faults])` or beside the units: it counts
  for all routes. A `Feature` that lists it: for the routes of that feature.
  A marked method that no app takes is said with a warning at the start.
- The most special class of the error wins. For the same class, the method of the
  feature wins over the one of the app. Two for one class in one place stop the
  start.
- `@on_error(Exception)` is the last net. It leaves every `VectorError`, which has
  its answer already. `@on_error(Conflict)` or `@on_error(VectorError)` take
  those.
- `@on_error(Invalid)` words wrong input, also the engine's own 422 and also for a
  route that runs without Python: Python is asked only for the refused request.
  `error.fields` holds the problems. A 400 and a 415 are not given to it.

How it runs:

- After the transaction of the request was rolled back. It may use `@db` and open
  one of its own.
- A fault of the app is in the log with its traceback also when a method answers
  it. An error inside the method, or another return value, is a 500 and both are
  in the log.
- It never gets a cancellation or `SessionClosed`.
- A stream: only before the first item. A session is open already and ends by its
  close code. Jobs and listeners keep their own retries; `@on_error` does not see
  their errors.
- A route without Python (`@db` and `@command` on one method) asks it only for a
  422: its 404, 409 and 503 are written by the engine. A route whose `check(...)`
  raises a class of your own that an `@on_error` method takes runs through
  Python, so the method is asked.
- A stop of the app waits for it, as for a handler.

A provider with `yield` sees the error of the request at its `yield`
([injection](injection.md#cleanup-with-yield)).

## The errors of a database

| What happens | Answer |
| --- | --- |
| A unique rule or a key is taken | 409 `E_CONFLICT`, `code is taken` |
| A row that a value points to is not there | 404 `E_NOT_FOUND`, `shelf not found` |
| Other rows still point to a row that is removed | 409 `E_CONFLICT` |
| A value out of the range of its column, or a rule of the table | 422 `E_VALIDATION` |
| A lock that took too long, a deadlock, no free connection, a slow statement | 503 `E_UNAVAILABLE` |

A message names the field where the database names it, never the value, and holds
no SQL. The 422 of a database does not name the field. The text of the database is
in the log.

## A 500 and its id

A fault of the app is `500 E_INTERNAL` with the text `internal error`. When a
handler, an `@on_error` method, a route without Python or the answer of a module
route fails, the answer has the header `X-Request-Id` and the log line ends with
the same id: `Shop.pay failed, request 3f9a0c1d5e6b7a80`. The engine makes the
id itself; an `X-Request-Id` of a client is not used.

## In OpenAPI

A route that takes input lists 400 and 422, with the schema of `fields`.
