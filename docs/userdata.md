# The data of one person: export and erase

The module `userdata` shows and erases what an app keeps about one user. It needs
the modules `db` and `jobs`. Add it with `vector2 install userdata`.

## Mark your models

A field says whose row it is. The database module does the rest, in Rust:

```python
from vector2.db import Model, Person, Personal, Ref, key


class Order(Model, tenant=True):
    id: UUID = key()
    owner: Annotated[str, Person(erase="delete")]


class Line(Model, tenant=True):
    id: UUID = key()
    order_id: Annotated[UUID, Ref(Order), Person(erase="delete")]


class Account(Model, tenant=True):
    id: UUID = key()
    user_id: Annotated[str | None, Person(erase="blank")]
    email: Annotated[str | None, Personal()]


class Invoice(Model, tenant=True):
    id: UUID = key()
    user_id: Annotated[str, Person(erase="keep", reason="tax law")]
```

- `Person(erase=...)` is on the field with the user id (`str`, `int` or `UUID`),
  or on a `Ref` to a marked model: then the row belongs to who owns that row.
- `"delete"` removes the row. `"blank"` empties this field and every
  `Personal()` field, which all need `| None`. `"keep"` leaves the row and needs
  `reason=`, which every report shows. There is no default.
- Rows that are only marked as deleted (`Deleted`) are shown and really removed.
  Rules of `only` do not count. `@cached` answers of the tables are cleared.
  Encrypted fields are shown open to the person.
- With `row_security = true` (PostgreSQL) these statements bind the tenant as
  the other work of the app does.
- Every statement holds the tenant of the request and the exact user, compared
  again in Rust. Rows that point to others go first.
- Every database entry with models of the app is asked. A table is named
  `db.TABLE`, or `db.ENTRY.TABLE`.

The start is refused, with what to change, when:

- a `Ref` to a marked model has neither `Person(...)` nor `on_delete="set_null"`;
- rows would be deleted while rows that point to them stay;
- `Person` references go in a circle, or one model has two different `erase=`;
- a marked model has no tenant (`tenant=True`): its rows of one
  user id could belong to any tenant.

A field named like a person (`user_id`, `owner_id`, `customer_id`, `email`,
`phone`, `address` and some more) in a model without a mark, or left by
`"blank"`, is `NOT COVERED` in every plan and a warning at the start in `dev`.
`NotPersonal()` on the field ends it. `vector2 check` says it too, as the warning
`personal.unmarked` at the line of the field, with why and what to write.

## Methods: files and outside systems

A mark covers the rows of your models. Files, another service or a payment
provider need two methods for each kind of data, on a unit or a service:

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
  runs, and the jobs that a running saga or batch still needs, are waited for;
  everything else goes at once.
- An export is stored nowhere, and its next block is only for who started it.
  Every export and erase leaves a row: who asked and
  the counts (`given` for an export), never a value. After an erase the user id in it is a hash.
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
| oauth | the programs that the person gave access, with what they may do and until when | all of them | nothing |
| login | account, sessions, API keys, two-step, recovery codes, passkeys, login codes (no secret) | the account and all of these | the row that ends its tokens |
| roles | memberships, the log | memberships | the log of role changes |
| jobs | jobs, batches, sagas | the same, once a batch or saga has ended; a waiting job of another module only forgets the user | |
| agents | runs, spend | the same | |
| rag | queued documents | the name of who queued them | the documents are the tenant's |
| notify | preferences, notices, mail, SMS and push messages | the same; a message that waits is then not sent | |
| webhooks | the events of notices (`notify`, way `webhook`) | the same; one that waits is then not sent | what your endpoints received already |
| payments | payments | nothing; with `[payments] keep_days` the names go when that time is over | a record of charges |
| uploads | files of unfinished uploads | the same | finished files belong to the app |

The rows of your own models are covered by their marks, above.

Not searched, because nothing names a user: stored events, webhook events that your
app sends itself, rag documents, MQTT and broker inboxes. The webhook event of a
notice that an earlier release stored names no user either: it goes when it is
older than `[webhooks] keep_days` (30 by default). Login attempts are counted under a hash of a
name or address and go by themselves. A mail job of `notify` that was put by an
earlier release keeps its address and text, with no user, until `[jobs]` removes it
(`keep`, `keep_dead`); such a mail is not sent once its notice is erased. With several services, a report covers the
service that was asked.
