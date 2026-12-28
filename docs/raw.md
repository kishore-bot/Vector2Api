# Raw routes

`@raw` is for a body that is not JSON and not a form: a signed payload of another
system, XML, a protocol of your own. You get the request as it came and write the
bytes yourself. Everything else is typed, so use `@query` and `@command` where you
can.

```python
from vector2 import App, Caller, Header, Reply, Request, raw, unit


@unit(path="/hooks")
class Hooks:
    @raw("POST", "/echo", public=True)          # a real app says allow=
    async def echo(self, request: Request) -> Reply[bytes]:
        return Reply(request.body, media="application/xml", headers=[Header("X-Seen", "yes")])

    @raw("GET", "/report/{number}")             # a signed-in caller
    async def report(self, number: int, request: Request, caller: Caller) -> Reply[bytes]:
        kind = request.query_value("as") or "plain"
        return Reply(f"{number} {kind} for {caller.user_id}".encode(), media="text/plain")


app = App(Hooks, tokens={"dev-token": Caller("acme", "ann")})
```

```sh
curl -k --data-binary '<a/>' https://localhost:8443/hooks/echo
curl -k -H 'authorization: Bearer dev-token' 'https://localhost:8443/hooks/report/7?as=csv'
```

## What the method takes

`@raw(method, path)` with `GET`, `POST`, `PUT`, `PATCH` or `DELETE`. The method
takes `request: Request`, `caller: Caller`, the `{name}` parts of its path (typed
and checked), `ClientAddress` and what is injected. A body class, a form or a
value of the query as a parameter stops the start: read them from the `Request`.

| `Request` | |
| --- | --- |
| `method`, `path`, `query` | as sent; `query` without the `?` |
| `body` | `bytes`, at most `[limits] max_body_bytes` (else 413) |
| `headers` | `Header(name, value)`, names in lower case |
| `header(name)`, `header_all(name)` | the first, or all |
| `cookie(name)` | as sent, not decoded |
| `query_pairs()`, `query_value(name)` | decoded |

`Authorization`, `Proxy-Authorization`, `DPoP` and the cookies of the login
(`__Host-access`, `__Host-refresh`, `__Host-oidc`, `[security] session_cookie`
and that of the login module) are not there, and asking for one is an error that
says so. The engine has checked them: take `caller: Caller`. **Any other header
and cookie is there**, also a token or a key that your own system sends in one,
such as `X-Api-Key`. Do not log or echo a whole request.

## What it returns

`-> Reply[bytes]`: `value` is the body, `media` its type (without `;` parameters;
`application/octet-stream` when it is not said), `status` 200-299 or 400-599
(200), `headers` and `cookies` as in [a Reply](files_out.md#reply). The headers
that the engine writes are refused, also `Content-Type` (say `media=`) and
`Location` (so no redirect: that is `-> Redirect` of a `@query`). `204` and `205`
have no body.

## The same rules as everywhere

`allow=`, `public=True`, `guards=` and `around=` of the unit, `rate=`, `fresh=`,
the limits, CORS, compression and `@on_error`. A request with a login cookie that
writes needs an `Origin` of your server or of `[cors] origins`, or it is a 403. A
`GET` only reads; any other method is one transaction, as a command.

## What does not go

`success=`, `answer=` (also a wrapper of the app is not put around the bytes),
`once=True`, `share=True`, `etag=True`. A module cannot call the route (MCP, A2A,
GraphQL, gRPC, `client.call`): it says why. OpenAPI lists it with a body of any
type and no schema of the request. With `[server] errors = "problem"`, a 4xx or
5xx body of yours that looks like an error of the engine is rewritten.

## Testing

```python
reply = await client.post("/hooks/echo", content=b"<a/>", content_type="application/xml")
```

`json=`, `form=` and `files=` work too, and `headers=` takes any header.
`vector2 test --fuzz` calls a raw route with an empty body only.

`vector2 call POST /hooks/echo --header 'Content-Type: application/xml' < a.xml`
sends what comes on standard input.

## What you pay

The request is copied once: the headers, and the body into a Python `bytes`. The
route has a Python handler for every request. A route that is not `@raw` pays
nothing for this.
