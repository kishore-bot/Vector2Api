# Sessions in a cookie

`CookieSession[T]` keeps an object of the class `T` in the browser, such as a
cart or a look of the page. It needs no database and no module. The cookie is
encrypted and signed: the browser can neither read nor change it.

```toml
[session]
age = "7d"          # 1 minute to 90 days, counted from the last save
same_site = "lax"   # or "strict"
```

```python
from dataclasses import dataclass

from vector2 import App, CookieSession, command, unit


@dataclass
class Cart:
    items: list[int]
    theme: str = "light"


@dataclass
class Added:
    count: int


@unit(path="/cart")
class Shop:
    @command(path="/{item}", public=True)
    async def add(self, item: int, cart: CookieSession[Cart]) -> Added:
        now = cart.data or Cart(items=[])
        cart.save(Cart(items=[*now.items, item], theme=now.theme))
        return Added(len(now.items) + 1)


app = App(Shop)
```

```http
POST /cart/3 -> 200 {"count": 1}
```

The key has 32 characters or more. Without it the app does not start, also in
`dev`:

```sh
vector2 secrets set session.key
```

To change the key, store the old one as `session.previous_key` and the new one
as `session.key`. Cookies of the old key are still read; the next `save` uses
the new one.

## What it is not for

The server cannot end such a cookie, and an old copy can be sent again until it
expires. So never keep in it money, rights, roles, one-time codes, or anything
that the server must be able to take back. A login is a row in the database:
see [login](sessions.md).

## Rules

- `data` is None without a cookie, and for one that is too old, forged, of
  another key, or that no longer fits the class after a deploy.
- `save` takes only the class of the parameter and checks its rules.
- The cookie is written when the command succeeds, after its commit. An error
  writes none, also when `@on_error` answers it. The last `save` or `clear`
  counts.
- A `@query` can only read: a GET must not change anything. Save in a
  `@command`, or in a `@raw` route with a writing method.
- A write that carries the cookie needs an `Origin` of this server or of
  `[cors] origins`, else 403. An `Origin` of another website is refused also
  without the cookie: its form could replace the user's. Behind HTTP/2 and HTTP/3 a browser says that the
  page is of this server with `Sec-Fetch-Site`.
- Answers of these routes are `Cache-Control: private, no-store`, unless a
  `Reply` sets another.
- The cookie is `__Host-s-` and the class name, such as `__Host-s-shopping-cart`,
  with `Secure; HttpOnly; Path=/`. `SetCookie`, `Cookie()` and `Request` cannot
  read or write it. Two classes with one name, and more than 4 classes in an
  app, stop the start.
- The names in the cookie are those of Python, whatever `json_names` says.

## Logging in and out

The cookie is not tied to a user: a cart stays when somebody logs in, and also
when the login token has expired. So call `clear()` in the command that logs out.
On a shared computer the next person sees what is left.

## Size

A browser keeps about 4,096 bytes in one cookie, and sends all cookies with
every request. All session cookies together may take half of
`[limits] max_header_bytes` (16 KB), so each may have the smaller of 4,096 bytes
and that half divided by the number of classes. `save` raises `SessionFull` when a
value is too large: the client gets 422 `E_SESSION_FULL`, "the session is full",
and its cookie keeps what it had. Nothing else of the command is saved either,
because the error ends it. Keep ids in the cookie and the rest in the database.
Your method may catch it (it is also a `ValueError`) and answer in its own way. A proxy in front of
the app has a limit of its own, often 8 KB for all headers.

## Where it does not work

These stop the start: `@stream`, `@session`, jobs, events and other work,
`once=True`, `share=True`, `etag=True`, a route with a step of a module (such as
`@paid`), and a `Secret` in the class.

A module cannot call such a route (MCP tools, agents, GraphQL and
`client.call` of the test client): what it saves would be lost. The call is
refused with 422. In a test use `client.get` and `client.post`: the answer has
`response.header("set-cookie")`, and `headers={"cookie": ...}` sends it back
([testing](testing.md)).

A `CookieSession` can be passed to a service in the same process. It cannot
cross to another service of a split app.
