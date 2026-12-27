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
- In the flavor `release` both answer 404 unless `serve = true`. Where they are served, everybody who reaches the
  app can read the route names and permissions.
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

## Postman, Bruno and others

```
vector2 api export --openapi openapi.json
vector2 api export --postman shop.postman_collection.json
vector2 api export --bruno shop-bruno
```

Paths are relative to the app folder. `--postman` writes one collection file. `--bruno` writes a folder, which Bruno
opens as a collection; choose the environment `local`. Tokens are empty variables: fill them in the tool.

The export needs only the routes: it opens no database, makes no provider and runs no start hook.
