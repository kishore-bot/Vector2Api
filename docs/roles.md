# Who may do what: roles, `allow` and `only`

Add `"roles"` to `[modules] use` and give the app one `Access`, in `provide=`.
With it every route names a permission in `allow=`, or says `public=True` or
`allow=SIGNED_IN`. The engine checks it before any Python runs.

## Permissions and roles

```python
from vector2.roles import Access, Can, Role


class TaskCan(Can):
    MINE = "tasks:mine"
    ALL = "tasks:all"


class Member(Role):
    can = TaskCan.MINE


class Lead(Member):  # everything of Member, and more
    can = TaskCan.ALL


access = Access(roles=[Member, Lead])
```

A token may name roles (`member`, `lead`) beside or instead of permissions.

## `allow`: may this caller do this

A rule class with `allow` decides with more than the role. It is asked on every
route that names its permission. It gets the caller, the row that `{id}` in the
path names, and the body, by their types. Only `True` is a yes.

```python
@rule(TaskCan.MINE)
class OpenTask:
    def allow(self, user: Caller, task: Task) -> bool:
        return not task.closed
```

## `only`: which rows

`only` says which rows of one model a permission sees. It is read once at the
start and put into every read and write of the model, so no Python runs for a
request. See [database.md](database.md) for what it may use.

```python
@rule(TaskCan.MINE)
class OwnTasks:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id
```

A class may have `allow` and `only`. The row that `allow` gets is filtered too.

### Rules about attributes

Roles say what a kind of user may do (RBAC). A rule decides with what is true about
the user, the row and the request (ABAC). Keep attributes of users in a model of your
own, and let the rule look there:

```python
@rule(DocCan.READ)
class DepartmentDocs:
    def only(self, doc: Doc, user: Caller) -> bool:
        return doc.department.in_(find(Staff.department, where=[Staff.user_id == user.user_id]))
```

The database answers this in the same statement as the read. `allow` can use anything
that can be injected, such as a clock, and the values of the body:

```python
@rule(OrderCan.REFUND)
class SmallRefund:
    def allow(self, user: Caller, order: Order, body: Refund) -> bool:
        return body.amount <= order.total
```

### Rows that are written: `after`

A row that a call writes must fit `only` too. With `OwnTasks`, a user who adds a
task for somebody else, or gives a task away, gets a 403 and nothing is stored.

Some writes rightly move a row out of sight. Then say with `after` what a written
row must be. It takes the place of `only` for written rows:

```python
@rule(TaskCan.MINE)
class OwnTasks:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id

    def after(self, task: Task, user: Caller) -> bool:
        return task.team_id.in_(find(Member.team_id, where=[Member.user_id == user.user_id]))
```

Here the owner may hand a task over, but only inside a team of theirs. `return True`
lets every value be written.

- The database is asked about the stored rows, when the `@db` function has done all
  its steps and before anything is final. One row that does not fit undoes the call.
- A write of columns that the rule does not read asks nothing.
- It costs one more statement for each `@db` function that writes such columns.
- `after` reads what `only` may read, on the same model.
- Refused at the start: `after` without `only`, and a `change` of such columns in
  rows that it does not name. Name one row by its key, use `set_many`, or add `after`.

Name every rule in the one `Access`, and write the member in `allow=`
(`allow=TaskCan.MINE`), not its text:

```python
access = Access(roles=[Member, Lead], rules=[OpenTask, OwnTasks])
```

`only` counts for the permission of `allow=`, for the whole call: guards,
`@around`, providers, the handler and the contracts that it calls. A `@job` with
`allow=` reads as the user who asked for it. Work never asks the `allow` method
of a rule: only the permission and `only` count there.

```python
@job(allow=TaskCan.MINE)
async def export(self) -> None: ...
```

## Where `only` does not count

It belongs to one permission. Where that permission is not named, every row of
the tenant is seen:

- a route with another permission, with `allow=SIGNED_IN` or with `public=True`;
- work without `allow=`: a `@job`, a schedule, a `@listen` method, a message of
  a broker. It is the app's own work;
- start and stop hooks and the providers of the app;
- a route that MCP, an agent or another module calls has the rules of its own
  `allow=`, not those of the route that started it.

A `@state` is computed once for many readers, so it has no caller: it can read
only models without a rule. It ends with an error that names the method.

Also good to know:

- The `allow=` of a step such as `@paid` gives no rows: put the same permission
  on the route.
- A live `@session` keeps the permissions of the caller from when it was opened.
  A rule that reads `user.permissions` sees those until the session ends.

## Stored roles

Roles that admins change while the app runs, for each tenant:

```python
access = Access(roles=[Member], stored=StoredRoles(refresh=5))


@unit
class Team:
    access: Access

    @command(path="/members/{user}/{role}", allow=AccessCan.MANAGE)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)
```

### The first admin of a tenant

`give` needs somebody who already is an admin. For the first one there is `first_admin`. It
asks for no permission and works only while the tenant has no admin, so only code that you
trust may call it, such as the sign-up of a new company:

```python
@unit(path="/companies")
class SignUp:
    access: Access

    @command(path="/claim", allow=SIGNED_IN)
    async def claim(self, caller: Caller) -> None:
        await self.access.first_admin(caller.tenant, caller.user_id, Admin)
```

- Take the tenant and the user from the verified `Caller`, never from the request: who
  chooses these values is admin.
- The first signed-in person of a tenant who calls this route becomes its admin. When the
  tenants are made by you, call it from your own sign-up instead.
- `Admin` is a role of the code that has `AccessCan.MANAGE`.
- It does not work in `@on_start`, which runs before the stored roles are loaded.

A role can end by itself:

```python
await self.access.give(user, Auditor, until=datetime(2027, 1, 15, tzinfo=UTC))
await self.access.ends(user, Auditor)   # when, or None
```

- From that moment the role counts no more, on every worker. While the database cannot
  be read it can last up to twice `refresh` longer, as every change of roles.
- Nobody gives a role for longer than they have its permissions themselves. An admin
  until Friday makes no admin until Saturday, and puts no such permission into a
  stored role.
- An admin role that ends does not count as the admin that a tenant must keep.
- A fixed token of `tokens=` (only `dev`) gives roles to others, never to its own
  user, also not with `first_admin`: the role would stay when the token is gone.
- Giving the role again moves the end; without `until` it has none any more.
- The time needs a zone and must be still to come.

The permissions and the roles of the code stay in the code.
