# The data of one person: export and erase

The module `userdata` shows and erases what an app keeps about one user. It needs
the modules `db` and `jobs`. Add it with `vector2 install userdata`.

## Mark your own tables

A module cannot read the tables of your app, so you write two methods for each
kind of data, on a unit or a service:

```python
from vector2.userdata import Erased, person_erase, person_export


@dataclass(frozen=True, slots=True)
class OrdersOfUser:
    rows: list[Order]
    next: str = ""


@unit
class Orders:
    repo: OrderRepo

    @person_export("orders")
    async def export_orders(self, user: str, after: str = "") -> OrdersOfUser:
        ...

    @person_erase("orders")
    async def erase_orders(self, user: str, after: str = "") -> Erased:
        ...
```

- The parameters are always `user: str` and `after: str = ""`.
- An export gives one block. A `next` that is not empty asks for the block after.
- An erase removes the **first** rows that are left and counts them. Return
  `next` while more may be left. It may run again after a crash. If you blank
  rows instead, clear the user field too: the last walk looks again, and an
  erase is not done while your export still finds rows of the user.
- Rows that must stay: `@person_export("invoices", keep="tax law")`, without an
  erase method. The reason is in every report.
- The method runs for the tenant of the request, with no user and no rights. No
  rule of `only` counts. Filter by `user` yourself.
- Files that belong to a user (finished uploads, stored files) are yours: list
  them in your export and remove them in your erase.

## Ask

```python
block = await self.userdata.export(user_id)          # then export(user_id, after=block.next)
plan = await self.userdata.plan(user_id)             # tables, counts, notes, digest
request = await self.userdata.erase(user_id, plan.digest)
status = await self.userdata.status(request)         # "running" or "done", and the report
```

- The tenant is the one of the signed-in caller. Without a caller nothing is
  done, also not in a schedule or a command.
- An API key can export but cannot plan or erase.
- A user asks for their own data. For another user the caller needs the
  permission of the settings. Put `allow=` on your route as on any route.
- `plan` and `erase` count by reading every row, inside the request. A person
  with very many rows can pass the time limit of a request.
- `erase` compares the digest with a fresh count. If the data changed, it is
  refused: ask for a new plan.
- The erase runs as a job in blocks and goes on after a crash. At the end it
  looks again, and is done only when nothing that can go is left. A job that
  runs is waited for.
- An export is stored nowhere, and its next block is only for who started it.
  Every export and erase leaves a row: who asked and
  the counts, never a value. After an erase the user id in it is a hash.
- `removed` in a report can be below `planned` after a crash, or when one delete
  took other rows with it.

```toml
[userdata]
database = ""                    # the database entry, "" is [db]
permission = "userdata:others"   # to ask for another user
work_seconds = 60                # the time limit of one marked method
```

## What the modules give

| Module | Shown | Erased | Stays, and why |
| --- | --- | --- | --- |
| login | account, sessions, API keys, two-step, recovery codes, passkeys, login codes (no secret) | the account and all of these | the row that ends its tokens |
| roles | memberships, the log | memberships | the log of role changes |
| jobs | jobs, batches, sagas | the same, once a batch or saga has ended; a waiting job of another module only forgets the user | |
| agents | runs, spend | the same | |
| rag | queued documents | the name of who queued them | the documents are the tenant's |
| notify | preferences, notices | the same | |
| payments | payments | nothing | a record of charges |
| uploads | files of unfinished uploads | the same | finished files belong to the app |

Not searched, because nothing names a user: stored events, webhook bodies, rag
documents, MQTT and broker inboxes. Login attempts are counted under a hash of a
name or address and go by themselves. A mail of `notify` that still waits keeps
its address and text in a job that names no user. With several services, a report covers the
service that was asked.
