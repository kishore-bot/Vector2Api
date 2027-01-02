# gRPC

The routes of your app, also over gRPC. There is nothing to write: the services
and messages come from the handlers and their types.

```bash
vector2 install grpc
vector2 grpc proto        # writes grpc.proto
```

Commit `grpc.proto` and give it to your clients. Then start the app as always.

A handler `Orders.get` is the method `app.Orders/Get`. Unary calls and server
streams work, over HTTP/2 and HTTP/3. gRPC has no trailers over HTTP/1.1.

## The same checks

Routes that only an HTTP client can use are not offered: `@raw`, an answer that
is HTML, text, bytes, a file or a redirect, and a `CookieSession`. A `.proto`
file that still lists them stays good.

A call runs the route itself, as a request from outside would: the token or
cookie, permission, tenant, rate limits, types and `@paid` are the same. Send the
token in the metadata `authorization`. The login and `allow=` are checked before the
message is read, so a caller who may not call gets that status, not `INVALID_ARGUMENT`.

A refused call gets a gRPC status and a short class such as `permission denied`.
It gets no detail of what was wrong. `grpc-timeout` ends the route.

A route that reads request headers, such as a payment token, does not get them
over gRPC, so it refuses the call.

## The file of field numbers

Protobuf knows a field by its number, so the numbers must never change meaning.
`grpc.proto` keeps them. After a change of your types, run `vector2 grpc proto`
again: a new field gets a new number, and the number of a field that is gone stays
as `reserved`.

While the file does not fit the app, the app does not start, and the message says
to run the command.

## What protobuf cannot say

- A required value that may be `null`: leave the field out to say `null`. A value
  that may be left out gets its default then, so it cannot be set to `null`.
- A list that may be left out or be `null` is a message with `items`.
- A union, a list of values that may be `null`, or a `dict`: `bytes` with JSON.
- The items of a stream: each message has one `bytes value` with JSON.
- A dot or `-` in a name that protobuf cannot write: the whole object is JSON.

## Health

`grpc.health.v1.Health/Check` answers `SERVING` for the app and for each of its
services, without a token. `Watch` is not offered.

## Not offered

Reflection, so a client needs the `.proto` file. Client streams and streams in
both directions. Compressed messages.

## Settings

```toml
[grpc]
proto = "grpc.proto"      # a .proto file inside the app
package = "app"
max_message = 1048576     # bytes of one message, in and out
max_messages = 10000      # messages of one stream, then RESOURCE_EXHAUSTED
health = true
```

A refusal before the module runs (a body over the limit, too many calls of one
tenant) is a plain HTTP status without `grpc-status`. A rate that counts per client
address counts all callers without a token together over gRPC. One gRPC call counts
twice for the rate of its tenant: once at the door, once for the route.

A server stream takes a place of `max_live` until it ends; a unary call takes
none. In one worker 512 unary calls and 256 streams run at once.

Back to [start.md](start.md).
