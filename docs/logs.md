# Logs

A line that your code writes while a request is handled carries the id of that
request, so the lines of one request can be found together. Nothing to set up:

```python
import logging

from vector2 import App, query, unit

log = logging.getLogger("shop")


@unit(path="/shop")
class Shop:
    @query(path="/prices/{item}", public=True)
    async def price(self, item: str) -> int:
        log.warning("no price for %s", item)
        return 0


app = App(Shop)
```

```http
GET /shop/prices/tea -> 200 0
```

```text
no price for tea request_id=9f0c2a51d4e7b813
```

The answer of that call has `X-Request-Id: 9f0c2a51d4e7b813`. An answer gets
this header when a line of its request was written before it went out, and on
every 500. For a request that logs nothing, no id is made. A
stream sends its headers before most of its lines, so it may have none.

## What has an id

- A request, with all the tasks and `@on(...)` and `asyncio.to_thread` calls
  that it starts.
- A stream and a `@session`: one id for the whole of it.
- A job, a listener, `@on_message` and other work that a module runs: an id of
  its own, the one the module gave the run when it gave one.
- `@on_success` and `@on_error`: the id of the request that they follow. An
  `@on_error` for input that the engine refused has a new one.

A line outside all of these has `-`. So does a line that a module writes
itself, unless it ends in `, request <id>` as the line of a 500 does.

With `[pulse] enabled = true`, the id is the trace id of the request. A
`traceparent` header counts only from the addresses in `[pulse] trust`, so a
client cannot choose its id. A sent `X-Request-Id` is never used.

A line that a module writes stays one line: a new line or another control
character in it, which may come from a client or another service, is written as
its escape, such as `\n`. In the text form the engine also writes a
control character of a traceback this way, such as an escape in the message of
an error; the traceback keeps its lines.

## `[server] log`

How a line looks while the app configures no logging. As Python does then, only
warnings and errors are written.

```toml
[server]
log = "json"
```

```text
{"timestamp":"2026-12-28T10:00:00.000000Z","level":"WARNING","logger":"shop","message":"no price for tea","request_id":"9f0c2a51d4e7b813","route":"/shop/prices/{item}","kind":"request"}
```

`text`, the default, is the message with `request_id=` behind it. A traceback and
every other further line of a record stand four spaces in: a line at the left
edge always begins a record.

The keys of
`json`: `timestamp`, `level`, `logger`, `message`, and when there is one
`request_id`, `route` (the template, never the path that was asked for), `kind`
(`request`, `stream`, `session`, or the module that runs the work, such as
`jobs` or `events`), `trace_id` (with Pulse) and
`exception` (the traceback as one text). Nothing about the caller is added.
The values of `secrets.toml` are taken out of every line.

## In Vector Studio

In the flavor `dev`, Vector Studio starts the app so that lines come as `json`
and from `INFO` up, whatever `[server] log` says. It does this with the variable
`VECTOR2_DEV_LOG=json-info`, which `uat` and `release` ignore. It applies while
the app configures no logging: with your own logging, each line is shown as you
write it, without a level. An app that calls `logging.basicConfig` without a
level only after `App(...)` is made shows `INFO` lines then too.

## Your own logging

An app that configures `logging` keeps its own format; `[server] log` then does
nothing. Every record has `request_id`:

```python
import logging

logging.basicConfig(format="%(levelname)s %(request_id)s %(name)s %(message)s")
```

A record that already has `request_id` from `extra=` keeps it.
