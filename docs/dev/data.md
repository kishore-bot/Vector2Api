# 🗄️ Data

Tables are Python classes. A `Model` is a table, its fields are columns. The default database is PostgreSQL. SQLite, MySQL, MongoDB and Neo4j are supported through port adapters (see [Databases](#-databases)).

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
| `counts(select, *conditions)` | Several counts in one query. See below. |
| `counts_of(ref, key, *conditions)` | The same for the rows of one parent, with `NotFound` for a missing parent. |
| `add(row)` | Insert. |
| `add_all(rows)` | Insert up to 1,000 rows, all or none, in the same order. |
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

A statement that fails ends its transaction: PostgreSQL refuses the rest. In a `@command`, put a write that may fail in `async with db.transaction():`, which undoes only that part. `NotFound` from `add` for a missing tenant reference does not end it.

### Several counts in one query

`db.counts` gives the number of rows, and then one number for each condition. PostgreSQL, SQLite and MySQL read the rows once, so the numbers belong together. MongoDB and Neo4j count each one alone.

```python
total, open_, late = await db.counts(
    Select(Order).where(Order.customer == "Ana"),
    Order.status == "open",
    (Order.status == "open") & (Order.due < today),
)
```

`db.counts_of` counts the rows that point at one row, and raises `NotFound` when that row does not exist for the caller. On PostgreSQL the check and the counts are one statement. The other databases send the check first.

```python
total, open_ = await db.counts_of(Task.project_id, project_id, Task.status == "open")
```

### What a command costs

Each statement is one trip to the database. A `@command` whose first statement is a read, such as `db.get(..., lock=True)`, starts its transaction in the same trip. `db.add` checks the tenant references of the row (`Ref`) in the same statement that stores it, and holds those rows until the transaction ends.

`db.add_all` on PostgreSQL stores rows of one model together: one statement checks and holds the tenant references, then one `INSERT` stores up to 128 rows. So 300 rows with references take 6 statements in place of 300, and 2 rows take as many as two `db.add`. Rows of different models, rows where other fields are given, and the other databases go one by one.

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

### Filters of a page

`.filter(...)` lets the client ask for a part of the rows. A field alone means "equal". A filter with a name takes any condition, and `Given` stands for the value that the client sends:

```python
from vector2 import Given, Through, query, unit


@unit
class Tasks:
    listed = query(Task, path="/", allow="tasks:read").newest().page(20, most=100).filter(
        Task.status,                                                          # ?status=open
        due_before=Task.due < Given,                                          # ?due_before=2027-01-31
        q=Task.title.icontains(Given) | Task.notes.icontains(Given),          # ?q=milk
        label=Through(TaskLabel.task_id, TaskLabel.label_id),                 # ?label=7
    )
```

- The value has the rules of the field. A text to search for has 1 to 100 characters, and `%` and `_` in it are plain characters. A wrong value is 400.
- `Through(ref, to)` finds the rows that a link table connects with the key that the client sends. The tenant and the soft delete count in the link table too.
- One filter takes one value. Put fixed conditions in `.where(...)`. A page has at most 8 filters.

The rules are the same as in a `@command` with `db.add`, `db.update` and `db.delete`:

- The tenant comes from the caller. A tenant in the body is refused. A row of another tenant, or a deleted one, is 404.
- With `version()`, the client sends the version it read: in the body for `update`, and as `?version=` for `delete`. If somebody changed the row since, the answer is 409.
- A value that is taken already is 409. A reference to a row that is not there is 400, or 404 for a row of a tenant model. A row that another row still needs cannot be deleted: 409.
- Each write is one transaction. After a deadlock it runs again, up to three times.
- `.where(...)` works on `get`, `update` and `delete`: a row must fit it too. `.only(...)` picks the fields of the answer. `query(Order, path="/x/{id}")` picks another path.

Startup refuses what Rust cannot do, so nothing is left out in silence:

- a database that is not PostgreSQL. On the others, write a `@query` with `db.all` and `db.counts`;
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
- This works on every database. See [Databases](#-databases) for the differences.

## 🧾 Audit log

A hash-chained log per tenant (`python/vector2/data/audit.py`). Each entry has a sequence number and a digest of the one before.

```python
from vector2.data import audit

await audit.record(db, tenant="acme", actor="user-1", action="order.cancel",
                   target="order:42", detail={"reason": "duplicate"})

entries = await audit.entries(db, caller)        # needs the audit:read permission
broken_at = await audit.verify(db, "acme")       # None when the chain is intact
```

`vector db migrate` makes the table `audit_rows` when a module of your app imports `vector2.data.audit`. `audit.audited(...)` wraps a sink so that calls are recorded. Use `verify` in a scheduled job to detect tampering.

## 🔌 Databases

`[database] kind` picks the adapter (`python/vector2/config/settings.py`):

| `kind` | Adapter | Notes |
| --- | --- | --- |
| `postgres` (default) | Native Rust engine | Replicas (`replicas`, `replica_max_lag`), `replica=True` on queries. |
| `sqlite` | `vector2.data.port.sqlite` | `name` is the file, relative to `vector.toml`. |
| `mysql` | `vector2.data.port.mysql` | Needs the `mysql` extra (`pip install "vector2api[mysql]"`) and `user`. |
| `mongodb` | `vector2.data.port.mongo` | Needs the `mongodb` extra (`pip install "vector2api[mongodb]"`) and `user`. Transactions need a replica set. |
| `neo4j` | `vector2.data.port.neo4j` | Needs the `neo4j` extra and `user`. Set `port = 7687` (the default 5432 is PostgreSQL's). Community Edition. |

### The same everywhere

Your code does not change between databases. These work the same on all databases:

- The same `Model`, `Repo[T]`, `db.get/find/all/first/count/add/update/change/delete` and `query(...)` code.
- Filters `=`, `<>`, `<`, `<=`, `>`, `>=`, `In`, `Like` (`contains`, `starts_with`, `icontains`, `istarts_with`, with `%`, `_` and `\` taken as text), `Not`, `and`/`or` and `None`.
- Tenant isolation on every read and write, and the version and unique checks.
- Soft delete: `delete` marks the row, reads skip it, `restore` brings it back.
- Field rules: `Range`, `MinLen`, `MaxLen` and choices refuse a bad value with the same message everywhere.
- `add_all` and `transaction()` (all or nothing).
- `Repo.linked(rows, Model.ref_field)`, which loads the rows that a Ref points at.

The shared suite `tests/test_one_orm.py` runs these same tests on every backend. Feature differences come from `vector2.data.port.features` (`ADAPTERS[kind].features`), not from the kind name.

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

### Where the databases differ

| Topic | PostgreSQL | SQLite | MySQL | MongoDB | Neo4j |
| --- | --- | --- | --- | --- | --- |
| Transactions | Yes, nested ones are savepoints | Yes, nested ones are savepoints | Yes, nested ones are savepoints | Yes, with a replica set. Nested ones join the outer one. A standalone server is refused before any write | Yes. Nested ones join the outer one; a failed inner block fails the whole transaction |
| Isolation names | All three | Any name; SQLite always runs serializable, which is at least as strong | All three | `read committed` and `repeatable read` only (snapshot). `serializable` is refused | `read committed` only; other names are refused |
| Decimal `<`, `>`, order | Yes | Yes, by a sort key (34 significant digits, exponents -999 to 999; more is refused) | Yes, up to 10 decimal places and 28 whole digits, else refused | Yes (Decimal128, 34 digits at most) | Yes, by a hidden sort key with the same limits as SQLite |
| Times | Microseconds | Microseconds, stored in UTC | Microseconds, in UTC | Milliseconds. Microseconds are cut (rounded down) on write and in filters | Microseconds, stored as fixed-width UTC text |
| Field rules (`Range`, `MinLen`, `MaxLen`, choices) | Yes, as a CHECK in the database | Yes, as a CHECK | Yes, as a CHECK | Yes, checked in code on add, update and change (same message) | Yes, checked in code on add, update and change (same message) |
| Ref checks on add/update | Same tenant, and the row must exist | Same tenant, and the row must exist | Same tenant, and the row must exist | Same tenant, and the row must exist (no foreign keys, so checked in code) | Same tenant, and the row must exist (checked in code; each Ref is also a relationship) |
| `on_delete` | Done by foreign keys | Done by foreign keys | Done by foreign keys | Done in code. `cascade` and `set_null` need a transaction, so they are refused on a standalone server | Done in code, in one transaction, before anything is written. Every model the program defines is known to it |
| Row locks (`lock=True`) | Yes | No | Yes | No: use a `version()` field and `save()` | Only `get`/`find` with `lock=True`, inside a transaction. `.lock()` is refused |
| Raw SQL (`db.sql`) | Yes | Yes | Yes | No | No |
| Migrations, cache, replicas, jobs | Yes | No | No | No | No |
| Many rows in one update (`set_many`) | Yes | Yes | Yes | No: use `update` or `change` for each row | No, the same |
| Graph paths (`db.reach`) | No | No | No | No | Yes, up to 5 hops |
| Search without case (`icontains`) | Yes, `ILIKE`. Letters fold as the database locale does | Only ASCII letters (`Ä` and `ä` differ) | Yes, `LOWER` on both sides. Accents follow the column's collation | Yes, regex with `i`. Unicode case tables, no `ß` as `SS` | Yes, `toLower` on both sides. One letter for one letter, so `ß` stays `ß` |

A Ref check reads the target row and takes no lock on it. Only PostgreSQL locks it. On the other databases, a delete of the target that runs at the same instant can get past the check.

### Search without case

`Model.field.icontains(text)` and `istarts_with(text)` find text whatever the case of its letters. `%`, `_` and `\` in `text` are plain characters on every database, and the search never runs as a pattern you wrote.

- The same SQL-side search does not use a plain index on the column: every row's letters are folded first. Plan for a scan of the table, or a narrower filter (a tenant, a state) first. Vector2 creates no trigram or text index for it.
- PostgreSQL folds with the locale of the database. Dotted and dotless Turkish `i` are not special there.
- SQLite folds ASCII letters only, so `Ärger` does not match `ärger`. Its plain `contains` also folds ASCII letters, because SQLite's `LIKE` does.
- MySQL folds letters by the lowercase rule, then compares with the collation of the column. Accents (`ä` and `a`) match on the usual `_ci` collations.
- MongoDB uses its regular expression engine with the `i` option. It folds letters with the Unicode tables and does not turn `ß` into `SS`.
- Neo4j lowers both sides with `toLower`, one letter for one letter, so `ß` stays `ß`.
- Plain `contains` and `starts_with` stay case-sensitive on PostgreSQL, MongoDB and Neo4j. On MySQL they follow the column's collation.

Tests: `tests/test_one_orm.py::test_search_ignores_case_and_keeps_wildcards_plain` runs on every backend that has a server. Without one, only SQLite and PostgreSQL ran (see the phase record).

### Many rows in one update

`db.set_many(Model, Model.field, {key: value, ...}, keep_version=...)` sets one field of many rows, each to its own value:

```python
await db.set_many(Item, Item.position, {first.id: 1, second.id: 2}, keep_version=True)
```

- All or none: one transaction. A key with no row of this tenant (or a deleted row) raises `NotFound`, and nothing changes.
- Typed: each value goes through the field's own rules, as in `db.update`. A field that points at a row of a tenant model is refused; use `db.update`, which checks that row.
- Tenant-safe: each statement carries the tenant of the caller, so a row of another tenant never changes, even with its key.
- Bounded: at most `SET_MANY_LIMIT` (1,000) keys; split a longer dict.
- A model with `version()` needs `keep_version=True`. It says that these changes do not count as a new version. A reader who read the old version then gets no `Conflict`. Use it only for values such as positions that no other write depends on.
- It is one statement per key inside the transaction, not one SQL statement for all keys. Plain UPDATE statements stay simple on every database.
- Available on PostgreSQL, SQLite and MySQL. MongoDB and Neo4j do not have it and say so.

### Raw SQL errors

- `{Caller.tenant}` in `db.sql` is refused with the value to write instead: take `caller: Caller` in the route and write `{caller.tenant}`.
- `db.sql` needs the class of its rows: `await db.sql(t"SELECT ...", Total)`. Only a write without `RETURNING` needs none.
- A raw `UPDATE ... SET` on a model's table is refused with the hint to use `db.update`, or `db.change` for numbers.

### Relations: `linked`

`Repo.linked` loads the rows that Ref fields point at, without one query per row:

```python
orders = await orders_repo.find().all()  # any list of Order rows works
customers = await orders_repo.linked(orders, Order.customer_id)
name = customers[order.customer_id].name
```

It makes one `db.all(... In ...)` query per 1000 keys. The tenant and soft-delete filters come from `db.all`, so a deleted or other-tenant customer has no entry.

### A row with its children: `load`

A class says what to load. `db.load` reads it:

```python
@dataclass
class TaskFull:
    id: int                          # columns of Task, by their names
    title: str
    items: Annotated[list[ItemView], Children(Item.task_id)]
    labels: Annotated[list[LabelView], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
    blocked_by: Annotated[list[int], Children(Blocker.task_id, only=Blocker.blocker_id)]
    comments: Annotated[int, Count(Comment.task_id)]

full = await db.load(TaskFull, id)   # 404 when there is no such task
```

As a route that Rust answers without Python:

```python
@unit
class Tasks:
    one = query(Task, allow="tasks:read").get(TaskFull)   # GET /tasks/{id}
```

| Mark | Gives |
| --- | --- |
| `Children(Item.task_id)` | The rows whose `Ref` points at this row |
| `Through(Link.task_id, Link.label_id)` | The rows at the other side of a link table, each once |
| `Count(Comment.task_id)` | How many there are |
| `only=Item.id` | A list of one column instead of objects |
| `by=Item.rank.desc()` | The order. Without it the oldest comes first |

- Each load issues one database statement. PostgreSQL returns binary records. SQLite and MySQL return ordered SQL rows, MongoDB uses one aggregation, and Neo4j follows the declared references in one Cypher query. The load uses the current transaction.
- MongoDB limits the aggregate result for one parent to its maximum document size. Use separate queries for a response larger than that limit.
- The tenant and the soft delete count in every part: the row, the children, the links and what they point at.
- A list holds up to 1,000 rows. More is an error, never a short list. Write `Annotated[list[X], MaxLen(5000), Children(...)]` for more, up to 9,999.
- A wrong class stops the app at startup when a route answers with it.
- Children of children are refused. Load them with a query of their own.

### Soft delete on each database

- A row with `deleted_at: Deleted = None` is marked, not removed. The same rule holds on all databases.
- A row where the field is missing (Mongo) or null counts as not deleted.
- A soft delete does not cascade to rows that point at it, on any database. A new row may point at a soft-deleted row, as on PostgreSQL. Neo4j follows the same rule.
- Before this change, SQLite and MongoDB removed rows for real when `delete` ran. Rows already removed are gone.

### Rows written by 0.3.0

On SQLite, the times of `now()` fields need [one repair](upgrade-to-0-4.md#sqlite-times-of-030).

### Rows written by 0.2.0

Old rows still read. They may compare wrongly with new rows:

- SQLite times written by 0.2.0 kept the caller's offset (`+00:00`). Text order and equality against new rows (`Z`, fixed width) can be wrong. Rewrite them, or filter them in code.
- SQLite decimals written by 0.2.0 are text such as `12.50`. They sort, compare and match as the new form (`12.5`) does.
- MongoDB times written by 0.2.0 already had milliseconds only, so they match new filters.
- MongoDB decimals written by 0.2.0 are text. `=` and `In` filters match both the text and the new Decimal128 form. Range filters (`<`, `>`) and ORDER BY match only the new form, so old rows are missed there.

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

`reach` walks only nodes of the same tenant that are not soft-deleted. It is a Neo4j feature: other databases raise a clear error. Cascades and `reach` know every model the program defines, so import them all before you use them. Transactions use read committed only. Decimal `<`, `>`, ordering and `change()` on decimals, and `sql`, are not available on Neo4j. Field rules are checked in code.

## 🧮 Sums, pages, saves, search, secrets

All of these keep the tenant, the soft delete and the `only` rules of a route, on all five databases.

### Sum, average, min, max, group by

```python
from vector2.data.group import CountRows, Sum

@dataclass
class ByState:
    state: str                                      # no mark: a group column
    orders: Annotated[int, CountRows()]
    total: Annotated[Decimal, Sum(Order.total)]     # also Avg, Min, Max

rows = await db.group(ByState, Select(Order).where(Order.paid == True))
total = await db.sum(Order.total)                   # also db.avg, db.min, db.max
```

- The field types are checked against the columns. Where there may be no value, write `| None`.
- Sorting is by group columns. More than 1,000 groups need `.limit(...)`.
- Decimals stay exact. Neo4j cannot add decimals exactly, so it refuses `sum` and `avg` of them.

### A page with the total

```python
page = await db.page(Select(Order).newest(), size=20, after=cursor)   # page.items, page.next, page.total
```

`page.next` goes back in as `after`. A route may return `Page[Order]` (`vector2.data.paging.Page`). Sort columns must not allow `None`. In a repo query it is `.paged(size=20, after=cursor)`.

### Insert or update

```python
stored = await db.save_by(Order(number="A-1", total=total), Order.number)
```

The columns are those of one `Unique()` or `unique=[...]`. An existing row gets every field of the one you pass, so a field that you leave out becomes its default. Two calls at the same moment give one row. A row of another tenant is never touched and a deleted row stays deleted: both raise `Conflict`. With `version()`, a row that carries a version must still be the stored one. It is one statement on PostgreSQL, SQLite and MongoDB; MySQL, Neo4j and encrypted models read and then write. A route with an `only` rule for the model refuses it.

### Text search

```python
from vector2 import Searchable

class Order(Model, tenant=True):
    note: Annotated[str, Searchable()]

await db.all(Select(Order).where(Order.note.search("red bike", ranked=True)))
```

Every word must be there; case does not matter and signs are not syntax. `ranked=True` puts the best first. It cannot go with `db.page`.

| Database | How | Note |
| --- | --- | --- |
| PostgreSQL | full text, GIN index from the migrations | no stemming |
| SQLite | a function over every row | no index, for small tables |
| MySQL | `FULLTEXT` index | words of 1 or 2 letters are left out, `foo_bar` is one word; rows of an open transaction are not found |
| MongoDB | text index | one `Searchable()` per model; not inside `\|` or `~` |
| Neo4j | full text index | |

MongoDB finds only rows that were written after the field became `Searchable()`, because a search uses a hidden field next to it. Write the older ones once more: `await db.update(row, note=row.note)`.

### Encrypted fields

```python
from vector2 import Encrypted

class Card(Model, tenant=True):
    id: UUID = key()                                # a UUID or str key, not an int
    tenant_id: str
    number: Annotated[str, Encrypted()]
```

```sh
python -c "import base64,os; print(base64.b64encode(os.urandom(32)).decode())"
vector secrets set database.encryption_key
```

AES-256-GCM with a new nonce each time, bound to the table, field, tenant and row key: a value copied elsewhere does not open. To change the key, put the old one in `database.old_encryption_keys` (commas between several) and the new one in `encryption_key`; a value gets the new key when it is written again. Renaming the table or field makes old values unreadable. A missing key shows at the first read or write of such a model, not at the start.

Rows that were stored before you added `Encrypted()` hold plain text, and reading them is an error. Encrypt them in the same release: read them with `db.sql` into a class of your own, and write each value back with `db.update` or `db.set_many`.

Refused: searching, sorting, filtering, grouping, `Unique`, `Index`, `Ref`, `db.load`, `db.sql` into the model, and routes without Python. A SQL query into another class gives the sealed text. Jobs and events that carry a row carry the plain text.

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
