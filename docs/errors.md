# Errors

Every error has one shape:

```json
{"error":{"code":"E_NOT_FOUND","message":"there is no order 9"}}
```

With `errors = "problem"` in `[server]` it is RFC 9457
(`application/problem+json`), with `code` and, for wrong input, `fields`.

## All codes

| Status | `code` | Who answers it, and when |
| --- | --- | --- |
| 400 | `E_BAD_REQUEST` | The request cannot be read: not JSON, not UTF-8, a broken head or query string, a bad `Idempotency-Key`. |
| 401 | `E_UNAUTHORIZED` | No caller, or a token that does not count. `Unauthorized`. |
| 403 | `E_FORBIDDEN` | The caller may not do this. `Forbidden`. |
| 404 | `E_NOT_FOUND` | No route, or `NotFound`. |
| 405 | `E_METHOD` | The path does not support the method. |
| 408 | `E_TIMEOUT` | The request took too long to arrive. |
| 409 | `E_CONFLICT` | `Conflict`: the request clashes with the current state. |
| 413 | `E_TOO_LARGE` | The body is larger than `max_body_bytes`. `TooLarge`. |
| 415 | `E_MEDIA_TYPE` | The body is not sent as `application/json`. |
| 422 | `E_VALIDATION` | The request was read and a value breaks a type or a rule. `Invalid`. |
| 422 | `E_IDEMPOTENCY_KEY` | The `Idempotency-Key` belongs to another request. `KeyReused`. |
| 429 | `E_RATE_LIMIT` | Too many requests. `RateLimited`. |
| 500 | `E_INTERNAL` | A fault of the app. The reason is in the log, never in the answer. |
| 502 | `E_UNCERTAIN` | Nobody knows whether it was done. `Uncertain`. |
| 503 | `E_OVERLOAD`, `E_UNAVAILABLE`, `E_POOL_TIMEOUT`, `E_DATABASE_DOWN`, `E_ROLES_UNKNOWN` | Try again later. `Unavailable`. |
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

## `fields`: every problem at once

```json
{"error":{"code":"E_VALIDATION","message":"the request is not valid","fields":[
 {"in":"body","field":"name","rule":"min_length","limit":1,"message":"must have at least 1 character"},
 {"in":"body","field":"age","rule":"max","limit":150,"message":"must be at most 150"}]}}
```

`in` is `body`, `path`, `query` or `header`. `rule` is a short fixed name, so a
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
| `json`, `form`, `head` | The request cannot be read. These are 400. |

The path and the query string are checked first, together. The body is checked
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

## In OpenAPI

A route that takes input lists 400 and 422, with the schema of `fields`.
