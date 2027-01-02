# OpenAPI and the docs page

Add the module and the app describes itself.

```toml
[modules]
use = ["openapi"]

[openapi]
title = "Shop"
version = "1.0.0"
server = "https://api.example.com"
```

- `GET /openapi.json` is OpenAPI 3.2, made from the same types that check requests.
- `GET /docs` is one page. It loads nothing from the network.
- Without `serve` both are served only in the flavor `dev`. In `uat` and `release` they answer 404 unless
  `serve = true`. Where they are served, everybody who reaches the
  app can read the route names, the permissions, how one signs in and the address of an outside provider.
- `securitySchemes` and the `security` of each operation follow `[login]` and `[oidc]`: bearer token, API key,
  DPoP, the cookie of the browser, OpenID Connect. Without either, a bearer token.
- A `[security] content_security_policy` of the app also applies to `/docs`. A browser keeps to both policies, so
  one that forbids inline scripts stops the page.
- If `[server] errors = "problem"`, set `errors = "problem"` here too.

The docstring of a handler is its summary and description. Examples are JSON below a heading:

```python
@command
async def change(self, id: int, order: Order) -> Order:
    """Changes an order.

    Example request:
        {"note": "leave at the door"}
    """
```

Values of members named like a password, token or key are replaced by `<secret>`. An example that is not JSON is
left out. Defaults of parameters are never written.

## Signing in and "Try it"

Open an operation on `/docs` to send a request. **Authorize** takes a token or an API key, signs in with name and
password when the module `login` is in use, or sends you to the provider of `oidc`. A token stays in the memory of
the page: a reload forgets it, and it is never put in the storage of the browser, the address or a log. With
`[login] cookie = true`, and after a sign-in at a provider, the browser keeps cookies instead: they stay after a
reload, until **Sign out of this browser**. The address of the page must then be in `[login] origins`. A
closed route has a lock, its permission and `fresh=`; a 401 opens the dialog. A token bound with DPoP needs a tool
that signs proofs. The address after `#` is the operation: it can be sent to somebody.

## Tags and webhooks

`tag=` and `about=` of `@unit` name the group of its routes. Without them: the name of the class and the first line of
its docstring. The groups are in the order in which the app lists its units.

What the app sends to others stands under `webhooks` when it is declared: `@outgoing` on the dataclass of an event,
`@sends` on the command that sends it (the module [webhooks](webhooks.md)). OpenAPI `callbacks` are not written: no
method takes the address to call from its request.

```toml
[modules]
use = ["openapi"]
```

```python
from dataclasses import dataclass

from vector2 import App, command, query, unit
from vector2.webhooks import outgoing, sends


@outgoing("order.paid")
@dataclass
class OrderPaid:
    """An order is paid."""

    order: int


@unit(tag="Orders", about="What was bought.")
class Shop:
    @query(public=True)
    async def mine(self) -> list[str]:
        return []

    @command(public=True)
    @sends(OrderPaid)
    async def pay(self) -> None:
        return None


app = App(Shop)
```

```http
GET /openapi.json -> 200
GET /docs -> 200
```

## Postman, Bruno and others

```
vector2 api export --openapi openapi.json
vector2 api export --postman shop.postman_collection.json
vector2 api export --bruno shop-bruno
```

Paths are relative to the app folder. `--postman` writes one collection file. `--bruno` writes a folder, which Bruno
opens as a collection; choose the environment `local`. Tokens are empty variables: fill them in the tool.

The export needs only the routes: it opens no database, makes no provider and runs no start hook.
