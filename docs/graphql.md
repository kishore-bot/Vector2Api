# GraphQL

The module `graphql` serves your routes over GraphQL. You write no schema: it is
made from the routes when the app starts.

```bash
vector2 install graphql --from dist
```

```toml
[modules]
use = ["graphql"]

[graphql]
path = "/graphql"            # POST, and GET for reads
```

## The schema

A read (`@query`) is a field of `Query`. Every other route (`@command`) is a
field of `Mutation`. The name is the unit and the method: `Orders.recent_paid`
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
a route is left out, and the log names it once. `@stream` and `@session` routes
are not offered: there are no subscriptions yet.

`vector2 graphql schema` writes the schema to `schema.graphql` (setting
`schema`).

## Who may call

Each field runs its route, with the caller of the request. Permissions, guards,
tenant, row rules, rate limits and payment checks are those of a normal request.
Send the token as always: `Authorization: Bearer ...`, or the session cookie.
There is no separate rule for GraphQL: a route without `public=True` needs a
caller, also here.

- A `POST` must have `content-type: application/json`. With the session cookie
  it also needs an allowed `Origin`, like every write.
- A `GET` runs only queries of routes that are served with `GET`.
- A route sees no header of your request. So a payment door answers with its
  refusal, and there is no idempotency key.

## The request

`query`, `operationName`, `variables`. Aliases, fragments, `@include`, `@skip`
and `__typename` work. The fields of a mutation run one after the other. The
fields of a query run side by side, and two equal ones run once.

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
