# GraphQL

The module `graphql` serves your routes over GraphQL. You write no schema: it is
made from the routes when the app starts.

```bash
vector2 install graphql
```

```toml
[modules]
use = ["graphql"]

[graphql]
path = "/graphql"            # POST, and GET for reads
```

## The schema

A `@stream` route is a field of `Subscription`. A read (`@query`) is a field of
`Query`. Every other route (`@command`) is a field of `Mutation`. The name is the unit and the method: `Orders.recent_paid`
is `ordersRecentPaid`. Two routes with one name stop the start.

The arguments of a field are the parameters of the method. All root fields may
be null, so one refused field does not take the others with it.

| In Python | In GraphQL |
| --- | --- |
| `bool`, `str`, `float` | `Boolean`, `String`, `Float` |
| `int` with limits inside 32 bits | `Int` |
| other `int` | `Long` (a number, or a text of digits) |
| `Decimal` | `Decimal` (always a text) |
| `date`, `datetime`, `UUID`, `bytes` | `Date`, `DateTime`, `UUID`, `Base64` |
| `list`, dataclass, `X \| None` | list, object or input type, nullable |
| a `Literal` or `Enum` of names | an enum |
| `-> None`, or an answer without a schema | `JSON` |

A union, a `dict` and a dataclass without fields cannot be said in GraphQL. Such
a route is left out, and the log names it once. `@session` routes are not
offered, and neither are routes that only an HTTP client can use: `@raw`, an
answer that is HTML, text, bytes, a file or a redirect, and a `CookieSession`. A `@stream` route that gives `AsyncIterator[Order]` is a field of
`Subscription` with the fields of `Order`; an item without a schema is `JSON`.

`vector2 graphql schema` writes the schema to `schema.graphql` (setting
`schema`).

## Who may call

Each field runs its route, with the caller of the request. Permissions, guards,
tenant, row rules, rate limits and payment checks are those of a normal request.
Send the token as always: `Authorization: Bearer ...`, or the session cookie.
There is no separate rule for GraphQL: a route without `public=True` needs a
caller, also here. When no field of the app is public, a request without a login
is answered 401 before its document is read, also `__typename` and introspection.

- A `POST` must have `content-type: application/json`. With the session cookie
  it also needs an allowed `Origin`, like every write.
- A `GET` runs only queries of routes that are served with `GET`.
- A route sees no header of your request. So a payment door answers with its
  refusal, and there is no idempotency key.

## The request

`query`, `operationName`, `variables`. Aliases, fragments, `@include`, `@skip`
and `__typename` work. The fields of a mutation run one after the other. The
fields of a query run side by side, and two equal ones run once.

## Subscriptions

```python
@stream(allow="orders.read")
async def changes(self, caller: Caller) -> AsyncIterator[str]:
    async for change in self.orders.of(caller.tenant):
        yield change
```

The socket is at `/graphql/ws` and speaks
`graphql-transport-ws`, the protocol of the library `graphql-ws`. Its path does
not follow `[graphql] path`. WebSocket needs the TCP listener:

```toml
[server]
http_tcp = true
```

In a browser, without a library:

```js
const socket = new WebSocket("wss://api.example.com/graphql/ws",
                             ["graphql-transport-ws", "bearer." + token]);
socket.onopen = () => socket.send(JSON.stringify({type: "connection_init"}));
socket.onmessage = ({data}) => {
  const message = JSON.parse(data);
  if (message.type === "connection_ack") {
    socket.send(JSON.stringify({id: "1", type: "subscribe",
                                payload: {query: "subscription { ordersChanges }"}}));
  }
  if (message.type === "next") console.log(message.payload.data);
};
// To stop: socket.send(JSON.stringify({id: "1", type: "complete"}));
```

The library `graphql-ws` offers its own protocol only. To add the token, give
`createClient` a `webSocketImpl` that also offers `"bearer." + token`, or use the
login cookie, which the browser sends by itself.

**Who may.** The token is that of the opening: the header `Authorization`, the
protocol `bearer.TOKEN`, or the session cookie. A token in `connection_init` is
refused with the close code 4403; the message before the close says how to send
it. A page of another origin gets 403, by the rule of every session
(`[cors] origins`). The socket itself is public, as the HTTP paths are: each
subscription, query and mutation passes the checks of its own route. So a
missing or wrong token opens a socket that reaches `public=True` routes only.

**What runs.** Each `subscribe` runs one route: permission, guards, tenant, row
rules and rate as for a request. A subscription has exactly one root field.
Queries and mutations over the socket run as over HTTP, with the same limits.
The answer of a refusal is an `error` message.

**The end.** `complete` of the client, a lost connection, or a stop of the app
ends the handlers at once, also a mutation that is still running. A client that
reads slowly holds its handlers; after `write_timeout` without room the engine
closes with 1013. All subscriptions of one socket share it, so a slow client
slows all of them; a handler that is slow holds no other.

**A caller who loses the right.** Exactly this holds:

- Logout, a switched-off account or an expired token closes the socket with 4401
  within about 15 seconds, and every handler ends. This needs the socket to have
  been opened with a token that was valid.
- A role that is taken away counts for the next `subscribe`. A subscription that
  already runs is asked again every 5 seconds whether its caller still may (the
  permission and the age of the login, not the guards), and ends with an `error`
  `E_FORBIDDEN` when not. Stored roles reach a worker within `refresh` seconds.
- A permission that is written in the token itself holds as long as the token.

| Setting | Default | What it limits |
| --- | --- | --- |
| `max_subscriptions` | 10 (64 at most) | operations of one socket at once; one more gets `error` |
| `max_message` | 131072 | bytes of one message of a client |
| `init_timeout` | 10 | seconds to send `connection_init` (4408) |
| `max_subscription_time` | 3600 | seconds of one subscription; then `error`, subscribe again |

A socket takes a seat of `[limits] max_live` (64) and one of the 512 calls that
the module runs at once, which HTTP requests share. A subscription takes one of
the 256 streams that modules read at once in a worker. An item, cut to its
answer, must fit `[limits] session_send_bytes` (1 MiB).

Close codes: 4400 a message that is none of the protocol (also a binary or a too
large one), 4401 `subscribe` before `connection_ack`, or the token ended, 4403
a token in `connection_init`, 4408, 4409 an id that is in use, 4429 a second
`connection_init`, 4500 GraphQL is not ready. The engine sends no close reason.

## Errors

A field that fails is `null`, and `errors` has its `path`, the code of the route
in `extensions.code`, and the message that the route itself would show. The
`fields` of a validation error are in `extensions.fields`. A document that does
not be read is answered with status 400, and one that does not fit the schema
with 422, before any route runs.

## Limits

The limits of the document are checked before the first route runs;
`max_answer`, `parallel` and `time_limit` hold while the routes run.

| Setting | Default | What it limits |
| --- | --- | --- |
| `max_document` | 65536 | bytes of the document (the body may be twice this) |
| `max_tokens` | 4096 | words of the document |
| `max_depth` | 10 | fields inside fields |
| `max_fields` | 500 | fields and aliases, fragments spread |
| `max_fragments` | 50 | fragments of one document |
| `max_calls` | 20 (64 at most) | routes that one document runs |
| `max_cost` | 10000 | see below |
| `list_cost` | 20 | the size of a list without a page argument |
| `page_arguments` | `limit`, `first`, `page_size` | arguments that say the size |
| `parallel` | 8 | reads of one document at once |
| `max_answer` | 4194304 | bytes of the answer |
| `time_limit` | 30 | seconds for all routes of one document |

Cost: each field is 1, each route 10 more, and what is below a list is counted
once for each item: the page argument of the route, else `list_cost`.

The engine runs 512 calls of modules at once in one worker. Above that a field
gets `E_OVERLOAD`.

A route with `public=True` and `rate=` counts all anonymous GraphQL calls
together, apart from the calls from outside: a call of a module has no client
address.

## Introspection

`__schema` and `__type` answer in `dev` only. `introspection = true` turns it on
elsewhere, and `false` turns it off. No error suggests a name.

## Known documents

Put the documents of your own clients into a folder, one `*.graphql` file each.

```toml
[graphql]
documents = "graphql"
only_known = true            # refuse every other document
```

They are read and parsed at the start. A client sends
`"documentId": "sha256:HEX"` (or `extensions.persistedQuery.sha256Hash`), or the
same text. The hash is over the bytes of the file. A client cannot add a
document.
