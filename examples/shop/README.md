<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../docs/assets/logo-dark.png">
    <img src="../../docs/assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# Shop example

A small order service. Two tenants, `acme` and `globex`, share one server and one PostgreSQL database. Each tenant sees only its own orders.

Read it after the [getting-started guide](../../docs/dev/getting-started.md).

## What it shows

| Idea | Where |
| --- | --- |
| A table for one tenant | `features/orders/models.py`: `Order(Model, tenant=True)` |
| A native list (no Python per request) | `recent` in `features/orders/unit.py`: `GET /orders/recent` |
| Declared get, create, update and delete | `one`, `draft`, `move`, `drop` in the same file |
| A Python command | `place`: `POST /orders/place` |
| A handwritten partial update | `edit` changes only the supplied draft fields |
| A call to another unit | `place` calls `Stock.reserve`, a `@contract` in `features/stock/unit.py` |
| Permissions | `allow="shop.read"` and `allow="shop.write"`. Tokens are in `app.py` |
| Migrations | `migrations/0001_models.json`, made by `vector db generate` |
| Tests | `tests/test_shop_example.py` in the repository. It runs the app over HTTP/3 |

Routes, from `vector explain app.py`:

```text
POST    /orders/place   place   body
POST    /orders         draft   body  native
DELETE  /orders/{id}    drop    path: id  native
PATCH   /orders/{id}    move    path: id  body  native
PATCH   /orders/{id}/draft edit path: id  body
GET     /orders/{id}    one     path: id  native
GET     /orders/recent  recent  query: limit?, cursor?  native
```

## Run it

You need PostgreSQL, and Vector2API installed (see the guide). Run these in this folder.

1. Create the database:

   ```sh
   createdb shop
   ```

2. Set your PostgreSQL user and port in `vector.toml`. The password is not kept in that file.

3. Store the password. The first command makes a key that stays in `.vector/`:

   ```sh
   vector secrets init --flavor dev
   vector secrets set database.password --flavor dev
   ```

4. Make the tables:

   ```sh
   vector db apply
   ```

5. Start the server:

   ```sh
   vector dev
   ```

6. In a second terminal, place an order as `acme`:

   ```sh
   curl --http3-only --cacert .vector/cert.pem -X POST \
     -H "Authorization: Bearer ana-token" -H "content-type: application/json" \
     -d '{"product": "pen", "quantity": 2}' https://localhost:8443/orders/place
   ```

   Use `ben-token` to see the other tenant. It sees none of these orders.

## Change the models

Edit a model, then run:

```sh
vector db generate    # writes a new file in migrations/
vector db inspect     # shows the SQL before it runs
vector db apply
```

## Test it

The tests are in the repository, not in this folder. From the repository root, with PostgreSQL available (see `tests/postgres.sh`):

```sh
python -m pytest tests/test_shop_example.py
```

## Limits

- Stock is in memory. It starts again when the server restarts.
- The tokens in `app.py` are for local development only. Use `[auth]` in `vector.toml` in production.
