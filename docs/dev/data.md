# 🗄️ Data

Tables are Python classes. A `Model` is a table, its fields are columns. The default database is PostgreSQL. SQLite, MySQL and MongoDB are supported through port adapters (see [Databases](#-databases)).

## 🧱 Models

`features/orders/models.py`:

```python
from datetime import datetime
from typing import Annotated
from uuid import UUID

from vector2 import Deleted, Index, Model, Ref, Unique, key, now


class Order(Model):
    id: UUID = key()
    number: Annotated[str, Unique()]
    customer: str
    status: str = "open"
    created: datetime = now()
    deleted_at: Deleted = None          # soft delete, see below
```

Class options:

| Option | Meaning |
| --- | --- |
| `table="..."` | Table name. Default: the plural of the class name in snake case. |
| `tenant=True` | Adds a `tenant_id` column. Queries are limited to the caller's tenant. `tenant="name"` picks another name. |
| `unique=[("tenant_id", "number")]` | Unique constraints across columns. |

```python
class OrderItem(Model, table="order_items", tenant=True):
    id: int = key()
    tenant_id: str          # required with tenant=True; no default, the server fills it
    product: str
```

With `tenant=True` you declare `tenant_id: str` yourself, with no default value. A default is refused at startup: the server supplies the tenant from the caller.

Field helpers (`python/vector2/data/model.py`):

| Helper | Meaning |
| --- | --- |
| `key()` | Primary key. |
| `now()` | Filled with the current time. |
| `version()` | Version counter for optimistic checks. |
| `Unique()` | Unique column. |
| `Index()` | Index on the column. |
| `Annotated[int, Ref(Customer, on_delete="cascade")]` | Foreign key. `on_delete` is `"restrict"` (default), `"cascade"` or `"set_null"`. |
| `Deleted` | Soft-delete time field. |

## 🧭 Db

`Db` is the database handle. Units get it by type (`db: Db`).

```python
from vector2 import Db, NotFound, query, unit


@unit
class Orders:
    db: Db

    @query(path="/{id}", allow="orders:read")
    async def one(self, id: int) -> Order:
        return await self.db.get(Order, id)     # raises NotFound when there is none
```

| Method | Meaning |
| --- | --- |
| `get(model, key, lock=False, fresh=False)` | One row. Raises `NotFound`. |
| `find(model, key, ...)` | One row or `None`. |
| `all(select)` | List of rows. |
| `first(select)`, `count(select)` | First row, or a count. |
| `add(row)` | Insert. |
| `update(row, **changes)` | Update a row. |
| `change(model, key, *changes)` | Update by key. |
| `delete(row)` | Delete. For a soft-delete model, sets the time instead. |
| `transaction(isolation=None, read_only=False)` | Everything inside happens together, or not at all. |
| `create_tables(*models)` | Create tables. Mostly for tests; use migrations in projects. |
| `sql(template)`, `admin_sql(...)` | Hand-written SQL. Guarded; `admin_sql` needs `allow_admin_sql = true`. |

```python
async with db.transaction():
    order = await db.add(Order(number="A-1", customer="Ana"))
    await db.update(order, status="paid")
```

Errors: `NotFound`, `Conflict`, `DatabaseError`, `Unavailable`, `KeyReused`, `PoolTimeout`, `DatabaseDown`. Use `outside(...)` to mark code that must not run inside a transaction.

## 📚 Repo

A `Repo` is the repository of one model. It gives the common methods without writing them.

```python
from vector2 import Repo, command, unit


@unit
class Orders:
    orders: Repo[Order]

    @command(path="/", allow="orders:create")
    async def create(self, number: str, customer: str) -> Order:
        return await self.orders.add(Order(number=number, customer=customer))
```

The app fills `db` for you when a unit declares `Repo[Order]`. `Repo[Order]` sets `model`. (The tests set `db` by hand, as in `tests/test_repo.py`.)

Methods: `get`, `find(**fields)`, `add`, `add_all`, `save`, `remove`, `count`, `exists`. The query from `find` has `where`, `order`, `newest`, `oldest`, `limit`, `all`, `first`, `count` and `page(size)`.

```python
@unit
class OpenOrders:
    orders: Repo[Order]

    @query(path="/", allow="orders:read")
    async def list_open(self) -> list[Order]:
        return await self.orders.find(status="open").newest().page(10)
```

Your own queries: subclass with `@repo`.

```python
from vector2 import repo


@repo
class OrderRepo(Repo[Order]):
    async def by_customer(self, customer: str) -> list[Order]:
        return await self.find(customer=customer).all()
```

Put it in `features/orders/repo.py` and inject it by type. `python/vector2/data/repo.py` has the code.

## ⚡ Routes without Python

A query that stands in a unit can be a route that the engine answers in Rust, with no Python. The Python-hosted server and `vector2-server` (`vector build --native`) run the same Rust code.

```python
from vector2 import query, unit


@unit
class Orders:                                                          # served at /orders
    recent = query(Order, allow="orders:read").newest().page(20)       # GET    /orders/recent
    one = query(Order, allow="orders:read").get()                      # GET    /orders/{id}
    create = query(Order, allow="orders:write").create(Order.number, Order.customer)  # POST /orders
    change = query(Order, allow="orders:write").update(Order.status)   # PATCH  /orders/{id}
    remove = query(Order, allow="orders:write").delete()               # DELETE /orders/{id}
```

| Declaration | Request | Answer |
| --- | --- | --- |
| `.page(n)` | `GET`, `?limit=`, `?cursor=` | `{"rows": [...], "next_cursor": ...}` |
| `.get()` | `GET /{key}` | The row, or 404. |
| `.create(fields...)` | `POST /`, JSON body with these fields | The new row. Other fields get their default. |
| `.update(fields...)` | `PATCH /{key}`, JSON body with some of these fields | The row as it is now. A field you leave out stays. `null` sets `None`. |
| `.delete()` | `DELETE /{key}` | `null`. A soft-delete model only marks the row. |

The rules are the same as in a `@command` with `db.add`, `db.update` and `db.delete`:

- The tenant comes from the caller. A tenant in the body is refused. A row of another tenant, or a deleted one, is 404.
- With `version()`, the client sends the version it read: in the body for `update`, and as `?version=` for `delete`. If somebody changed the row since, the answer is 409.
- A value that is taken already is 409. A reference to a row that is not there is 400, or 404 for a row of a tenant model. A row that another row still needs cannot be deleted: 409.
- Each write is one transaction. After a deadlock it runs again, up to three times.
- `.where(...)` works on `get`, `update` and `delete`: a row must fit it too. `.only(...)` picks the fields of the answer. `query(Order, path="/x/{id}")` picks another path.

Startup refuses what Rust cannot do, so nothing is left out in silence:

- fields stored as JSON, defaults made by a `default_factory`, the tenant, the key (except a `str` key on `create`), `version()`, `now()` and `Deleted` as fields a client sends;
- middleware (such as `audit.audited`), `[cors]`, `[session]` and dated versions;
- writes in an app with `@cached` methods, whose results a write in Rust would not clear.

The query cache (`cache=` on a read) lives in one worker. A write through Rust clears it in the worker that served the write, as `db.update` does. Other workers, and Python next to `vector2-server`, keep their copy until its time runs out.

Use a `@command` when a write must do more, such as send mail, take a payment, write an audit entry or publish an event.

## 🗑️ Soft delete

Add `deleted_at: Deleted = None`. Then:

- `db.delete(row)` sets `deleted_at` and keeps the row.
- Reads skip deleted rows.
- `with_deleted()` (in `vector2.data.soft`) reads them too, as a context manager. `restore(db, row)` brings one back.

## 🧾 Audit log

A hash-chained log per tenant (`python/vector2/data/audit.py`). Each entry has a sequence number and a digest of the one before.

```python
from vector2.data import audit

await audit.record(db, tenant="acme", actor="user-1", action="order.cancel",
                   target="order:42", detail={"reason": "duplicate"})

entries = await audit.entries(db, caller)        # needs the audit:read permission
broken_at = await audit.verify(db, "acme")       # None when the chain is intact
```

`audit.audited(...)` wraps a sink so that calls are recorded. Use `verify` in a scheduled job to detect tampering.

## 🔌 Databases

`[database] kind` picks the adapter (`python/vector2/config/settings.py`):

| `kind` | Adapter | Notes |
| --- | --- | --- |
| `postgres` (default) | Native Rust engine | Replicas (`replicas`, `replica_max_lag`), `replica=True` on queries. |
| `sqlite` | `vector2.data.port.sqlite` | `name` is the file, relative to `vector.toml`. |
| `mysql` | `vector2.data.port.mysql` | Needs the `mysql` extra and `user`. |
| `mongodb` | `vector2.data.port.mongo` | Needs the `mongodb` extra and `user`. |
| `neo4j` | `vector2.data.port.neo4j` | Needs the `neo4j` extra and `user`. Set `port = 7687` (the default 5432 is PostgreSQL's). Community Edition. |

Not every feature works on every adapter. Check the feature report: `vector2.data.port.features` lists what each adapter supports.

```toml
[database]
name = "shop"
kind = "sqlite"
```

```toml
[database]
name = "shop"
kind = "postgres"
user = "app"
host = "127.0.0.1"
port = 5432
pool = 30
statement_timeout = 5
transaction_timeout = 10
replicas = ["db-replica-1:5432"]   # host or host:port, up to 32
```

`replicas` is for PostgreSQL only. Passwords come from the vault: `vector secrets set database.password`.

### Neo4j

With `kind = "neo4j"` the same `Model`, `Repo[T]` and queries work. Each table is a label, each column a property, and a `Ref` field is also a relationship from the row to its target.

```toml
[database]
name = "neo4j"
kind = "neo4j"
user = "app"
host = "127.0.0.1"
port = 7687
tls = "auto"
```

```python
class Customer(Model):
    id: int = key()
    name: str

class Order(Model):
    id: int = key()
    customer_id: Annotated[int, Ref(Customer)]
    total: int

# db.add(Order(...)) also creates (:orders)-[:CUSTOMER_ID]->(:customers).
# Rows within 2 hops of a customer, nearest first, each once:
orders = await db.reach(customer, Order, depth=2, limit=100)
```

`reach` walks only nodes of the same tenant that are not soft-deleted, and only models this process has used or created. It is a Neo4j feature: other databases raise a clear error. Transactions use read committed only. Decimal columns, `CHECK` rules and `sql` are not available on Neo4j.

## 🛠️ Migrations and checks

```sh
vector db init                  # set up migrations for this project
vector db generate              # make a migration from the models
vector db inspect               # review pending changes and their SQL
vector db apply                 # apply pending migrations
vector db status                # applied and pending
vector db rollback              # reverse the last one, if possible
vector db doctor                # connections, replication, long transactions
vector db analyze               # query plans, scans, missing indexes
```

Also `vector db schema diff`, `vector db migration create NAME`, `vector db migrate` (generate and apply) and `vector db baseline`. See [CLI](cli.md).

> [!NOTE]
> `apply`, `migrate`, `rollback` and `baseline` take `--approve DIGEST` to approve one exact reviewed plan. Review the plan first with `vector db inspect`.

## 🧩 Tenants

With `tenant=True`, queries and writes are limited to the caller's tenant. The tenant comes from the verified caller (`Caller.tenant`). `unscoped()` (in `vector2.data.tenant`) is the explicit escape hatch for code that must see all tenants. Keep it rare.
