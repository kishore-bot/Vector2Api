<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/logo-dark.png">
    <img src="../assets/logo.png" alt="Vector2API" width="420">
  </picture>
</p>

# Vector2API for AI coding tools

Short guide for AI tools (Claude, Codex, Copilot, others). Human docs: [`docs/dev/`](../dev/README.md). Machine index: [`llms.txt`](../../llms.txt).

## Rules

- Python 3.15. Units are `@unit` classes. Routes are `@query` (read) or `@command` (write).
- Every route has `allow="scope:action"` unless it is `public=True`.
- Get the caller with `caller: Caller`. Use `caller.tenant`. Never trust a tenant from the request body.
- Get dependencies by type: `db: Db`, `orders: Repo[Order]`, `storage: Storage`.
- Use `async def` for anything that waits. A plain `def` must return quickly.
- The server runs asyncio code on uvloop (Linux, macOS) or the standard loop (`[server] loop`, `VECTOR_LOOP`). Use the public asyncio API only, never loop internals.
- Errors: raise `NotFound`, `Conflict`, `Invalid`, `Forbidden`, `Unavailable` from `vector2`.
- Config goes in `vector.toml`. Typed settings use `@settings("section")` (`from vector2 import settings`).
- Secrets go in the vault: `vector secrets set section.field`. Never in code or `vector.toml`.
- Check your work: `vector check`, then `vector test`.
- Import only from `vector2` (top level) or documented modules. Do not import private names (`_x`).

## Layout of a generated app

`vector new my_shop` writes (default shape `modular`):

```text
app.py                  # App(Hello)
vector.toml             # [app], [server], [shape]
features/
  hello/
    models.py           # Model classes (tables)
    schemas.py          # request and answer types (dataclasses)
    unit.py             # @unit class with routes
    repo.py             # only when you need custom queries (@repo)
tests/test_hello.py
```

- `vector g unit orders` adds `features/orders/` with `models.py`, `schemas.py`, `unit.py`.
- Add `repo.py` only when `Repo[Model]` is not enough.
- A feature uses another feature only through its `unit.py` and `schemas.py` (`modular` shape).

## Recipes

### New route

```python
from dataclasses import dataclass

from vector2 import Caller, Invalid, NotFound, Repo, command, query, unit

from features.orders.models import Order


@dataclass
class NewOrder:               # a dataclass parameter is read from the JSON body
    customer: str


@unit
class Orders:
    orders: Repo[Order]

    @query(path="/{id}", allow="orders:read")
    async def one(self, caller: Caller, id: int) -> Order:   # id comes from the path
        order = await self.orders.get(id)
        if order.tenant_id != caller.tenant:
            raise NotFound(f"no order {id}")
        return order

    @command(path="/", allow="orders:create")
    async def create(self, caller: Caller, new: NewOrder) -> Order:
        if not new.customer:
            raise Invalid("a customer is needed")
        return await self.orders.add(Order(tenant_id=caller.tenant, customer=new.customer))
```

Parameters that are not a dataclass come from the path and query string. One dataclass parameter is read from the JSON body. A `@query` with a body is served with the QUERY method instead of GET.

Check the names with `vector explain app.py` before you rely on them.

### Roles, rules and login (0.4.0)

```python
class OrderCan(Can):
    READ = "orders:read"
    REFUND = "orders:refund"


class Staff(Role):
    can = OrderCan.READ


class Admin(Staff):                       # everything of Staff, and more
    can = OrderCan.REFUND


@rule(OrderCan.READ)
class OwnOrders:
    def only(self, user: Caller):         # which rows does the user see?
        return user.can(OrderCan.REFUND) or Order.owner == user.user_id


@provider
def access() -> Access:
    return Access(roles=[Staff, Admin], rules=[OwnOrders])


@provider
def login() -> Login:                     # from vector2.login import Login, SignIn
    return Login(sign_up=True, tenant="acme")


app = App(Orders, SignIn, provide=[access, login])
```

- A route names a permission (`allow=OrderCan.READ`), never a role. `allow=SIGNED_IN` is everybody with a token.
- `order: Order` with `{id}` in the path loads the row, in the caller's tenant. Do not load it by hand.
- Do not write your own password, token or role code. A complete app: [tutorial](../dev/tutorial.md).

### Data helpers (0.4.0)

```python
rows = await db.group(ByState, Select(Order))                        # a dataclass with CountRows(), Sum(...), Avg(...)
page = await db.page(Select(Order).newest(), size=20, after=cursor)  # page.items, page.next, page.total
row = await db.save_by(Order(number="A-1", total=5), Order.number)   # insert or update
found = await db.sql(t"SELECT id, total FROM orders WHERE total > {least}", Total)   # always with a class
```

`Annotated[str, Searchable()]` with `Order.note.search("red bike")`, and `Annotated[str, Encrypted()]` for secrets in a row.

### New table

```python
# features/orders/models.py
from vector2 import Model, key

class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str
    customer: str
    status: str = "open"
```

Then `vector db generate`, `vector db inspect`, `vector db apply`.

### Repository

```python
from vector2 import Repo, repo

@repo
class OrderRepo(Repo[Order]):
    async def open_for(self, customer: str) -> list[Order]:
        return await self.find(customer=customer, status="open").newest().all()
```

### Routes without Python

Simple reads and writes of one table can run in Rust alone. Declare them in the unit, with no method:

```python
@unit
class Orders:                                                        # served at /orders
    recent = query(Order, allow="orders:read").newest().page(20)     # GET    /orders/recent
    one = query(Order, allow="orders:read").get()                    # GET    /orders/{id}
    create = query(Order, allow="orders:write").create(Order.customer, Order.status)  # POST /orders
    change = query(Order, allow="orders:write").update(Order.status) # PATCH  /orders/{id}
    remove = query(Order, allow="orders:write").delete()             # DELETE /orders/{id}
```

- `create` and `update` name the fields a client may send. Never list the tenant, the key, `version()`, `now()` or `Deleted`.
- The tenant comes from the caller. A row of another tenant is 404.
- With `version()` the client sends the version it read: in the body for `update`, as `?version=` for `delete`. An old one is 409.
- Startup refuses what Rust cannot do: JSON fields, `default_factory`, middleware, `[cors]`, `[session]`, and writes in an app with `@cached` methods. Write a `@command` for those, and for anything that sends mail, pays, records an audit entry or publishes an event.

### API document

In dev the server answers `GET /openapi.json`, the same bytes as `vector export openapi`. `[server] openapi = true|false` overrides it (off in uat and release by default). Do not add an app route at that path while it is on: the start is refused.

### Typed settings

```toml
# vector.toml
[shop]
currency = "EUR"
```

```python
from typing import Literal

from vector2 import settings

@settings("shop")
class Shop:
    currency: Literal["EUR", "USD"]
```

### Secret

```sh
vector secrets set shop.api_key
```

```python
from vector2 import Secret, settings

@settings("shop")
class Shop:
    api_key: Secret   # from the vault, section [shop] in vector.toml
```

### Background job

```python
from vector2 import job, unit

@unit
class Orders:
    @job(retries=3, deadline="30s")
    async def send_receipt(self, order_id: int) -> None:
        ...

    @command(path="/{id}/receipt", allow="orders:create")
    async def request_receipt(self, id: int) -> str:
        return await self.send_receipt.later(id)   # returns the job ID
```

Run workers with `vector jobs run`.

### Roles and rules

```python
from vector2 import Access, Caller, Can, Role, provider, rule

class OrderCan(Can):
    READ = "orders:read"
    REFUND = "orders:refund"

class Staff(Role):
    can = OrderCan.READ

class Admin(Staff):              # has everything of Staff
    can = OrderCan.REFUND

@rule(OrderCan.REFUND)
class RefundRule:                # decides with the user, the row and the body
    def allow(self, user: Caller, order: Order, body: Refund) -> bool:
        return body.amount <= order.total

@provider
def access() -> Access:          # no parameters: read before the app starts
    return Access(roles=[Staff, Admin], rules=[RefundRule])

# in a unit
@command(path="/{id}/refund", allow=OrderCan.REFUND)
async def refund(self, order: Order, body: Refund) -> Order: ...
```

`order: Order` with `{id}` in the path loads the row. A route names a permission, never a role. With an `Access`, every route needs `allow=...`, `allow=SIGNED_IN` or `public=True`. A rule with `only(self, user) -> Condition` filters lists. Roles that admins add at run time: `Access(stored=StoredRoles())`. See `docs/dev/access.md`.

### Ready-made login

`App(Orders, SignIn, provide=[login])` with a `@provider` that returns `Login(sign_up=True, tenant="acme")` from `vector2.login`. Do not write your own accounts, password or token code. See [docs/dev/login.md](../dev/login.md).

### File storage

```python
from vector2 import FileRef, Storage

async def save(storage: Storage, name: str, data: bytes) -> FileRef:
    return await storage.put(f"receipts/{name}.pdf", data)
```

### Test

```python
# app.py: give the app a token for the test caller
from vector2 import App, Caller
from features.orders.unit import Orders

app = App(Orders, tokens={"demo": Caller("demo", "one", ("orders:read", "orders:create"))})
```

```python
# tests/test_orders.py
import pytest
from vector2.testing import TestApp, expect, scenario

from app import app


@pytest.mark.integration
@scenario
async def order_is_created():
    async with TestApp(app) as client:
        reply = await client.call("Orders.create", token="demo", data={"customer": "Ana"})
        expect(reply).success()
```

Run: `vector test`. Mark tests that need the database with `pytest.mark.integration`.

For new tests, a class with `@app_test(App(...))` and typed fields (`api: TestApp`, `mail: Fake[Mail]`) is shorter. See [testing](../dev/testing.md#-test-classes-with-injection).

### Feature flag

```toml
[flags]
new_search = true
```

```python
from vector2 import flag

if await flag("new_search"):
    ...
```

## MCP and Guard flow

Agents use the app through MCP. The operator controls the access.

1. Operator: `vector agent setup claude --role coding --level read` (add `--dry-run` first). Writes project MCP config, instructions and hooks.
2. The agent talks to `vector mcp` over stdio. It sees only the operations the operator exposed (`--expose Unit.method`).
3. Each request is checked by Guard (`vector guard pre TOOL ...`). Hooks run `vector agent hook <client> --pre`. An action that needs review answers `ASK` with an `action` name. Only the operator can approve it: `vector guard grant` at a terminal, then retry once. Naming the action grants nothing, and no flag or tool accepts an approval.
4. Before you write code: `find_code` with the task, and `decisions`. Before you change something: `who_uses`. After: `check_code` until it says `accepted`.
5. To change code without direct file access, call `propose_change`. A task (`vector agent task`) can limit the files. `G109` means: outside the task.
6. The operator reviews: `vector agent list`, then `vector agent apply ID` and types `APPROVE`. Or `vector agent reject ID`.
7. Check the activity: `vector guard activity`.

Tools Guard knows: `find_code`, `who_uses`, `decisions`, `check_code`, `project_map`, `explain`, `inspect_unit`, `explain_contract`, `check_architecture`, `security_scan`, `inspect_config`, `create_unit`, `run_tests`, `check_database`, `propose_change`.

## What NOT to do

- Do not invent names. Check each name in `vector explain` or in the code. If a name is not there, it does not exist.
- Do not use `vector split` or `vector join` expecting files to change. They only print a plan.
- Do not add `@query`/`@command` without `allow=` (unless `public=True` is on purpose).
- Do not put tokens, keys or passwords in code, `vector.toml`, logs, or tests. Use the vault.
- Do not trust tenant or user IDs from the request body. Use `Caller`.
- Do not call `unscoped()` or `admin_sql` in app code without a reason written next to it.
- Do not expose every operation to MCP. Use `--expose` for the ones you need.
- Do not apply proposals or run `vector db apply --approve` on your own. The operator does.
- Do not describe a feature as built unless the code has it. Mark anything else as planned.
- Install the framework from PyPI (`pip install vector2api`), and pin the version. It is alpha.
