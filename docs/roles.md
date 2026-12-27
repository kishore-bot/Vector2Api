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

- `add` does not check the new row against the rule.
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

The permissions and the roles of the code stay in the code.
