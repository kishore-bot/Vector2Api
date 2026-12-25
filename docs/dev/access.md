# 🔐 Roles and rules

Who may do what, in classes. A **role** is a list of permissions (RBAC). A **rule** looks at the user, the row and the request (ABAC).

> [!NOTE]
> New in 0.4.0. Plain `allow="orders:read"` with permissions in the token works as before, without any of this.

## One file

```python
from dataclasses import dataclass

from vector2 import Access, Caller, Can, Cors, Model, Rate, Role, key, provider, rule


class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    total: int


@dataclass
class Refund:
    amount: int


class OrderCan(Can):
    READ = "orders:read"
    WRITE = "orders:write"
    REFUND = "orders:refund"


class Viewer(Role):
    can = OrderCan.READ


class Staff(Viewer):          # everything of Viewer, and more
    can = OrderCan.WRITE


class Admin(Staff):
    can = OrderCan.REFUND


@rule(OrderCan.REFUND)
class RefundRule:
    def allow(self, user: Caller, order: Order, body: Refund) -> bool:
        return body.amount <= order.total


@provider
def access() -> Access:
    return Access(
        roles=[Viewer, Staff, Admin],
        rules=[RefundRule],
        cors=Cors("https://shop.example.com"),
        rate=Rate(100, per="minute"),     # for every route without its own rate
    )
```

A route names the permission, never the role:

```python
@unit
class Orders:
    db: Db

    @command(path="/{id}/refund", allow=OrderCan.REFUND)
    async def refund(self, order: Order, body: Refund) -> Order:
        return await self.db.update(order, total=order.total - body.amount)
```

`order: Order` with `{id}` in the path loads the row. `{order_id}` and `{order}` work too, for a route with two rows.

## What happens in a request

1. The engine reads the token and adds what the roles allow. Without the permission the answer is 403, before any Python runs.
2. The row is loaded in the caller's tenant. No row: 404.
3. The rules decide. No: 403.
4. Your method runs.

In a command on PostgreSQL the row is locked in step 2, so two refunds at the same moment cannot both pass the check. The other databases have no such lock: give the model a `version()` field.

`access` is found in the module of a unit, like every provider. In another file, pass it: `App(Orders, provide=[access])`. It has no parameters, because the app reads it before it starts. That is why a mistake stops the app and not a request.

## Rules

| Method | Question | A no is |
| --- | --- | --- |
| `allow(self, user: Caller, order: Order, body: Refund) -> bool` | May this happen? Take what you need: the caller, a row of the route, its body | 403 |
| `only(self, user: Caller) -> Condition` | Which rows does the user see? | 404, or not in the list |

```python
@rule(OrderCan.READ)
class OwnOrders:
    def only(self, user: Caller):
        return Order.owner == user.user_id      # True: every row. False: nothing
```

`only` is added to every read and write of that model in the route, on all databases: `all`, `first`, `count`, `counts`, `get`, `find`, `update`, `change`, `delete`, `set_many`. SQL by hand cannot be filtered, so `db.sql`, `db.reach` and a `db.load` with children of that model are refused there. New rows are not checked by `only`. Use `allow` with the body for them.

Both may be `async`, and annotated attributes are injected (`clock: Clock`, `db: Db`). So a limit that an admin can change is a row that the rule reads, not code.

A rule that raises says no, and the log has the reason. If the database is down, the answer is 503.

## What stops the app

- a route of your app without `allow`, `allow=SIGNED_IN` (everybody with a token) or `public=True`
- a rule that is not in `Access(rules=[...])`
- a rule that needs a row or a body which the route does not have
- a rule on a route without Python (`query(Order).page()`) or on a `@raw` route, because nothing could ask it. Roles work there
- `allow="admin"`, the name of a role

## Roles in the token

The names of roles stand in the claim that `[auth] permissions_claim` names, for example `permissions_claim = "roles"`. Permissions may stand there too. The name of a role is its class in kebab case: `ShopAdmin` is `shop-admin`. In dev and in tests:

```python
App(Orders, tokens={"ann-token": Caller("acme", "ann", ("admin",))})
```

A method can ask as well: `user.can(OrderCan.REFUND)`.

## Roles that admins add while the app runs

```python
Access(roles=[Viewer, Staff, Admin], rules=[RefundRule], stored=StoredRoles())
```

Run `vector db generate` and `vector db apply`: there are five new tables, `access_roles`, `access_grants`, `access_members`, `access_changes` and `access_log`. The migrations are for PostgreSQL. On the other databases make the tables with `db.create_tables(*StoredRoles.models)`. The permissions stay in the code, the roles and their members are in the database, per tenant.

```python
@dataclass
class NewRole:
    name: str
    permissions: list[str]


@unit
class Team:
    access: Access

    @command(path="/roles", allow=AccessCan.MANAGE)
    async def add(self, body: NewRole) -> None:
        await self.access.add_role(body.name, body.permissions)

    @command(path="/{user}/{role}", allow=AccessCan.MANAGE)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)
```

| Call | Does |
| --- | --- |
| `add_role(name, permissions)`, `change_role(...)`, `remove_role(name)` | Roles of this tenant |
| `give(user_id, role)`, `take(user_id, role)` | A stored role by name, or a class of the code |
| `list_roles()`, `roles_of(user_id)` | For an admin page |
| `first_admin(tenant, user_id, Admin)` | The first admin of a new tenant, from trusted code such as the sign-up. `Admin` needs `AccessCan.MANAGE` |

Rules that always hold:

- Every call needs `access:manage`, and nobody can give, change or take more than they have.
- A tenant that has a stored admin keeps one, also when two admins remove each other at the same moment.
- Each change is written to `access_log` in the same transaction.
- A permission in the database that the code does not know allows nothing.

**How fast:** each worker keeps the roles in memory, so a request needs no query. A change works at once in the worker that made it, and in the others after `StoredRoles(refresh=5)` seconds. For a permission that cannot wait, write `REFUND = Can("orders:refund", fresh=True)`: it asks the database for each request.

**When the database is down:** for up to twice the refresh time the last roles count. After that every route with a caller answers `503 E_ROLES_UNKNOWN`, because nobody can say whether a role was taken away.

All members are in the memory of every worker, and all are read again after a change. That is fine for some 100,000 members. We have not measured more.

## Not built yet

- `vector2-server` (without Python) refuses an app with roles or rules.
- `only` does not work on routes without Python.
- There is no ready admin page and no ready route.
