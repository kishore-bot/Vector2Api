# Database

A table is a class. A query is a normal function with `@db` above it. The
function is read once at the start and becomes a plan; its Python body never
runs for a request. PostgreSQL, SQLite, MySQL and MariaDB, MongoDB and Neo4j
take the same words.

## A model

```python
from typing import Annotated

from vector2 import MaxLen
from vector2.db import Encrypted, Index, Model, add, db, find, key


class Note(Model, tenant=True):
    id: int = key()
    tenant_id: str
    title: Annotated[str, Index()]
    picture: Annotated[bytes, MaxLen(65536)] | None = None
```

- The table of `Note` is `notes`, or what `class Note(Model, table="...")` says.
- A field is `int`, `float`, `str`, `bool`, `bytes`, `date`, `datetime`, `time`,
  `timedelta`, `UUID`, `Decimal`, or a `list[...]` or `set[...]` (stored as JSON).
  See [times, durations and sets](#times-durations-and-sets).
- `key()`, `now()` and `version()` are filled by the database.
- With `tenant=True` the engine adds the tenant of the request to every
  statement. A request without a tenant is refused.
- `Ref`, `Unique`, `Index`, `Searchable`, `Deleted`, [`Sorted`](#text-in-the-order-of-people-sorted) stand in `Annotated`.

## Text in the order of people: `Sorted()`

```python
class Task(Model, tenant=True):
    id: UUID = key()
    tenant_id: str
    title: Annotated[str, Sorted()]
```

`order=Task.title`, in `find`, `page`, `take` and children of a row, then gives
apple, Äpfel, banana, Zebra: the same on all five databases. `where=`, `==`, `<`
and search stay on the text itself, and a `group` cannot be ordered by it.

The engine stores the order in a hidden column `title_sorted1` with an index,
which no answer, log or export shows. On a table that exists, `vector2 migrate`
asks for a yes and fills the column for the rows that are there:

```
[review] tasks.title: sorted as people do. Adds a hidden column and its index, and fills it for the old rows.
```

- One more column and index: writes are a little slower.
- One order for all languages (the Unicode root order). Numbers in a text are
  compared digit by digit, so `"10"` comes before `"9"`.
- Only the beginning of a long text counts, about the first 100 Latin letters.
  Texts that agree there stand in the order of their key.
- Another program that writes the title writes no order: run `vector2 migrate`
  after it. The same makes the column again when a new version of the engine
  orders otherwise.
- `Sorted()` suits a plain `str` or `str | None`: no key, tenant, `Ref` or
  `Encrypted()`.
- Each `vector2 migrate` reads the tables with such a field once, to find what
  differs. During a rolling update old workers still write no order: run
  `vector2 migrate` again when the last one is gone.
- With `row_security` on PostgreSQL, `migrate` cannot see the rows of the
  tenants. It says which tables it did not fill: their old rows stand
  where rows without a title do, until their title is saved again. New rows are
  right.

Fields without `Sorted()` keep the order of their database.

## Keys and relations

Every model has exactly one primary key: a field with `= key()`. An `int` is counted by
the database, a `UUID` is made by the engine. `Ref` makes a relation: the field holds the
key of a row of another model.

```python
from typing import Annotated
from uuid import UUID

from vector2.db import Model, Ref, key


class Customer(Model, tenant=True):
    id: UUID = key()
    tenant_id: str
    name: str


class Order(Model, tenant=True):
    id: UUID = key()
    tenant_id: str
    customer_id: Annotated[UUID, Ref(Customer, on_delete="cascade")]
    seller_id: Annotated[UUID, Ref("Seller", on_delete="set_null")] | None = None


class Seller(Model, tenant=True, unique=[("shop", "number")]):
    id: UUID = key()
    tenant_id: str
    shop: str
    number: int
```

- A customer that does not exist, belongs to another tenant or was removed (with a
  `Deleted` field) is "not found" (404) and nothing is stored.
- `on_delete` says what happens to the orders when the customer is removed: `restrict`
  (the default: the customer stays, 409), `cascade` (they go too) or `set_null` (the field
  is emptied, so its type needs `| None`).
- A model that comes later in the file is named as text: `Ref("Seller")`.
- MongoDB has no links of its own, so the engine applies `on_delete` itself. It also
  looks at a model of the app that no `@db` function uses. It cannot see the model of
  another app that shares the database: rows there keep pointing to a removed one.
- Two fields that are only together unique are `unique=[("shop", "number")]`. A primary
  key of two fields does not exist.
- One to many: the rows that point here come with `Children`, their number with `Count`.
  Many to many: a model with two `Ref` in between, read with `Through`. See
  [a row with its children](#fewer-fields-and-a-row-with-its-children).

## Functions

```python
class Notes:
    @db
    def create(self, title: str) -> Note:
        return add(Note(title=title))

    @db
    def titled(self, title: str) -> list[Note]:
        return find(Note, where=[Note.title == title], order=Note.id, limit=10)
```

Call them from `async def` code: `await self.titled("a")`. The words are `get`,
`find`, `page`, `load`, `group`, `count`, `add`, `save`, `change`, `remove` and `check`.
In a `@command` the calls of one database share one transaction. [queries.md](queries.md) shows
each of them in one app.

## PostgreSQL on the same computer

Use its Unix socket: `host` is then the folder of the socket, and nothing goes
through the network. In our test one read and one write cost 12 % less CPU.

```toml
[db]
kind = "postgres"
host = "/run/postgresql"
```

In containers, share that folder with the app as a volume.

## How long a transaction may run

```toml
[db]
transaction_timeout = "10"   # seconds, the default
long_transaction = "1"       # seconds, the default
```

- After `transaction_timeout`, a PostgreSQL or MySQL transaction takes no more
  statement and is not committed: the call answers 503. A statement that runs at
  that moment is limited by `statement_timeout`, not stopped by this. MongoDB has
  the key too.
- A PostgreSQL or MongoDB transaction that was open longer than
  `long_transaction` writes a warning to the log when it ends.
- On PostgreSQL a relative `ca` path starts at the folder of the app.
- A PostgreSQL connection of the pool is replaced after 30 to 35 minutes, when it
  is not in use.

## Settings of PostgreSQL: what we measured

Tried one at a time with a small app (PostgreSQL 18, all rows in memory, one laptop,
short runs), against the defaults of PostgreSQL. Below 3 % is noise.

| Setting | Reads | Writes |
| --- | --- | --- |
| Unix socket instead of TCP, 4 workers | 1 to 12 % faster | 10 % faster |
| `shared_buffers = 1GB` | no difference | no difference |
| `max_wal_size = 8GB`, `checkpoint_timeout = 15min` | no difference | no difference |
| `wal_compression = lz4` | no difference | no difference |
| `commit_delay = 200` | no difference | no difference |
| `wal_sync_method = open_datasync` | no difference | no difference |
| `io_method = sync` | no difference | no difference |
| `jit = off` | no difference | no difference |
| `plan_cache_mode = force_generic_plan` | no difference | no difference (leave it: PostgreSQL keeps the plans of our writes by itself) |
| `synchronous_commit = off` | no difference | 15 % faster with 1 worker, 38 % with 4 |

- **Leave `synchronous_commit` on.** Without it a power cut can take the last
  writes, also those that a client was told are stored.
- `shared_buffers` and the size of the log matter when the data is larger than
  the memory, or when many writes run for a long time. This test shows neither.
- A write waits for the disk. A slow or shared disk costs more than any setting
  here gives: look at the time of a commit first.

## Fewer fields, and a row with its children

`find`, `get` and `page` take `into=`: a dataclass with some of the model's
fields, with the same types. Only those columns are read. For `page` it is a
dataclass with one `list[View]` and one `str | None`, under any two names.

```python
@dataclass
class TaskFull:
    id: int                                                  # columns of Task
    title: str
    notes: Annotated[list[str], Children(Comment.task_id, only=Comment.text, limit=5)]
    labels: Annotated[list[LabelView], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
    comments: Annotated[int, Count(Comment.task_id)]

@db
def full(self, id: int) -> TaskFull:
    return load(TaskFull, id)
```

A missing row is `NotFound`. The tenant, deleted rows and `only` rules hold on
every table. A list is in the order of `by=` and then the key, and has the limit
of `find` (`limit=` gives the first rows). A list holds no further lists.

It is one `get`, then one read for each list and number. On PostgreSQL a
function that writes and locks nothing sends them as ONE statement, without a
transaction; `statement_timeout` then limits the whole load. MySQL, SQLite,
MongoDB and Neo4j run the reads one after another. Every `@db` function that only
reads is sent like this, when no read needs a value of the one before it.

### The cursor of a page

`next` holds the values of the `order=` fields and of the key, of the last row
shown. It is plain text in base64: the client can read what it sorts by.

When the answer leaves out one of these fields (also the key), the cursor is
sealed with `db.encryption_key`, and without a key the app does not start:

```
Shop.list sorts by "score", but the answer leaves it out, so the cursor would show it.
Add score to the answer, sort by another field, or set db.encryption_key.
```

A sealed cursor is another text each time, opens only on the same function and
tenant, and old keys still open it. Any other text is refused with 422, as a
made-up cursor is.

A route that answers a `Page[Task]` as a `Page[Title]` leaves fields out too.
That is only guessed from the promised types: with a key the cursor is sealed,
without one the app starts with a warning. Read such a page with `into=`.

A client that can write rows can still learn the order of a hidden field from
where its own rows come.

## Functions that write

A function that writes sends the reads behind its last write together with that
write. PostgreSQL gets them as ONE statement, after the writes and in the same
transaction, so they see them; `statement_timeout` then limits these reads
together, not each one. `get(..., lock=True)` is one statement on
PostgreSQL and MySQL: after a wait for the other transaction it reads the newest
row, and a row that was removed or left the tenant is not found. With a rule of
`only` that looks into another table, the lock stays a statement of its own.

A taken value, a link to nothing, a row that is still used and a rule of a
column answer with `fields`, which name the inputs of the route
([errors](errors.md#the-errors-of-a-database)).

## Many rows, each with its own values: `set_many`

`change` writes the same values into every row it matches. `set_many` writes each
row its own values. The rows come from one list argument of a dataclass with the
key of the model and the fields to write, under the same names:

```python
@dataclass
class Move:
    id: UUID
    position: int

@db
def reorder(self, moves: list[Move]) -> None:
    set_many(Task, moves)
```

A field that the dataclass does not have stays as it is. A `None` empties the
field, so only a column that may be `None` takes one.

- All or none. One row that is not there, is deleted, belongs to another tenant or
  is hidden by a rule of `only` is "not found", and nothing changes. A link to a
  row that the caller cannot use is "not found" too.
- At most 1,000 rows in one call. The same key twice is refused. An empty list
  does nothing. A UUID key is written with its hyphens.
- The rows are locked in the order of the key, so two requests with the same rows
  do not wait for each other for ever.
- A model with `version()` counts each of its rows up, as `change` and `save` do.
  A reader of the old version then gets a `Conflict` from `save`.
- The call returns nothing.
- Refused at the start: rows of the model itself (they would write every field),
  no key, only the key, a name that the model does not have, another type than the
  column has, the key, the tenant, the version or the `Deleted` field.
- A module builds its plans in Rust and has no `set_many`.

It runs as a locked read that counts the rows, then one `UPDATE` (on SQLite one
prepared `UPDATE` run for each row, in the same transaction). With `audit=True`
each row gets one entry.

## One at a time: `lock=`

Some writes must not run side by side for one tenant: the next number of a
list, a limit of a plan, a total kept in a row. `lock=` on the command says so:

```toml
[modules]
use = ["db", "sqlite"]

[db]
kind = "sqlite"
name = ":memory:"
```

```python
from vector2 import App, command, unit
from vector2.db import Model, add, count, db, key


class Ticket(Model):
    id: int = key()
    number: int


@unit
class Tickets:
    @db
    def taken(self) -> int:
        return count(Ticket)

    @db
    def put(self, number: int) -> Ticket:
        return add(Ticket(number=number))

    @command(path="/", public=True, lock="tickets")
    async def take(self) -> Ticket:
        return await self.put(await self.taken() + 1)


app = App(Tickets)
```

```http
POST /tickets -> 200 {"id": 1, "number": 1}
POST /tickets -> 200 {"id": 2, "number": 2}
```

- Of all commands with the same lock name and the same tenant, one runs at a
  time, over all workers and machines. Other tenants do not wait. A public
  route has no tenant: then the name alone counts.
- All commands with the same name wait for each other, also those of other
  units. Give each thing that they protect its own name.
- The lock is held from the first database call of the command to its commit or
  rollback. What the command does before that first call is not locked.
- `@unit(lock="tickets")` is for every command of the unit; `lock=None` on a
  command takes it off. Queries, streams and sessions never take it.
- A command with `lock=` uses exactly one database, `[db]` or one `[db.NAME]`.
- PostgreSQL takes an advisory lock that goes in the same trip as `BEGIN`, and
  frees it before the disk has written the commit (see below). SQLite runs one writing
  transaction at a time in the whole database: there `lock=` with any name waits for every
  other write. The other databases have no such lock: the start and `vector2 check` refuse `lock=`.
- One process uses at most two connections for a lock, so a busy tenant does not
  use up the pool. The others wait without a connection, first come, first
  served. A wait in the process or in the database ends after
  `statement_timeout` of the entry with 503 and `Retry-After`.
- A command that calls a command of another feature (a contract) takes the lock
  for its own transaction only: the other command has its own and takes none.
- A `@raw` route that writes takes the lock of its unit too; `lock=None` turns
  it off.
- A client that leaves while its command waits keeps its place in the line until
  its turn; then it ends without a statement.

### When the lock is free: `lock_commit`

A commit waits until the disk has written it, about a millisecond. On PostgreSQL
a command with `lock=` does not hold its lock during that wait
(`lock_commit = "early"`, the default): it commits, the next command gets the
lock, and then it waits for the disk before it answers. One write to the disk
serves all commands of a process that wait, so many more run each second.

- **"Done" is told only when it is on the disk** (and on the synchronous replicas,
  if `synchronous_commit` asks for them). The answer, `@on_success`, the cache and
  an error or refusal of the command all wait for that.
- **The one difference:** another reader, a query or a command without this lock,
  may see a new row about a millisecond before it is on the disk. If the server
  loses power in that moment, the row is gone, although nobody was told "done".
  For payments and the like set `lock_commit = "disk"`.
- When the disk write cannot be confirmed (the connection is lost), the outcome is
  unknown, as with a lost `COMMIT`: the client gets an error, and nothing is run a
  second time.

```toml
[db]
lock_commit = "disk"   # the lock is held until the commit is on the disk
```

The setting is for each database entry. It does not change commands without
`lock=`, and SQLite has no such setting. Each process has one more connection
than `pool`, which only writes to the disk. Behind a pooler that shares one
server connection by transaction (PgBouncer), or an address that can move to
another server while the old one still answers, set `lock_commit = "disk"`: there
a connection does not show that the server is still the same one. The disk way is also taken, with a line
in the log at the first command with `lock=`, when the connections have
`synchronous_commit = off` by your own setting (then nothing waits for the disk)
or when the database role may not call `pg_logical_emit_message`, which writes
the disk here.

Use `get(..., lock=True)` when only the callers of one row must wait, and a
`version()` field when two writes of one row are rare: then nobody waits.

## Numbers for a dashboard

The answer of a function may hold made objects and lists of them. All the
`count(...)` of the answer are one statement, and a route that hands the answer
on is answered without Python.

Several numbers over the same rows: write them as `count(...)`, each with its own
`where`. The database reads the rows once for all of them. Each `group(...)` reads
them again, so use it when the groups are not known before.

```toml
[modules]
use = ["db", "sqlite"]
[db]
kind = "sqlite"
name = "dashboard.db"
```

```python
from dataclasses import dataclass

from vector2 import App, command, query, repo, unit
from vector2.db import Model, add, count, db, key


class Task(Model):
    id: int = key()
    priority: int
    done: bool


@dataclass
class Priority:
    priority: int
    open: int


@dataclass
class Dashboard:
    total: int
    done: int
    by_priority: list[Priority]


@repo
class Tasks:
    @db
    def create(self, priority: int) -> Task:
        return add(Task(priority=priority, done=False))

    @db
    def numbers(self) -> Dashboard:
        still = Task.done == False  # noqa: E712
        return Dashboard(
            total=count(Task),
            done=count(Task, where=[Task.done == True]),  # noqa: E712
            by_priority=[Priority(priority=p, open=count(Task, where=[still, Task.priority == p])) for p in (1, 2)],
        )


@unit(path="/")
class Board:
    tasks: Tasks

    @command(path="/tasks", public=True)
    async def create(self, priority: int) -> Task:
        return await self.tasks.create(priority)

    @query(path="/dashboard", public=True)
    async def dashboard(self) -> Dashboard:
        return await self.tasks.numbers()


app = App(Board)
```

```http
POST /tasks?priority=1 -> 200
POST /tasks?priority=2 -> 200
GET /dashboard -> 200 {"total": 2, "done": 0, "by_priority": [{"priority": 1, "open": 1}, {"priority": 2, "open": 1}]}
```

- A field is another result class, or a written list `[X(...), X(...)]` of them:
  at most 100 objects, and objects at most 5 deep in the answer.
- `[X(...) for p in (1, 2, 3)]` is written out at the start. It takes one name,
  constants written in the brackets, and no `if`. Every other loop is refused.
- The classes are checked at the start against what each field gets. The message
  names the line and the field.

## Optional filters

`optional(cond)` is left out when its argument is `None`. The condition uses one
argument, also on both sides of `|` or `&` (each side needs it) or inside `in_(find(...))`:
`optional(Task.title.contains(q) | Task.notes.contains(q))`. A function may have
12. Above 6, a combination is compiled at its first call, and at most 256 of
those are kept for each function.

## Groups

```python
@dataclass(frozen=True, slots=True)
class ByOwner:
    owner_id: str                          # no mark: grouped by it
    tasks: Annotated[int, CountRows()]     # a number for each group

@db
def owners(self) -> list[ByOwner]:
    return group(ByOwner, of=Task)
```

The marks are `CountRows`, `Sum`, `Avg`, `Min` and `Max`. A result without a
mark gives the values alone, each once. `group` takes `of=`, `where=`,
`order=desc("tasks")` and `limit=`.

`of=` may be left out when something else names the model: a `Sum`, `Avg`, `Min`
or `Max` of one of its columns, a column in `where=`, or being the only model in
the file of the function that has all the grouped fields. With none or two such
models the start is refused and says so.

## Text search

```python
@db
def matching(self, text: str) -> list[Note]:
    return find(Note, where=[Note.title.contains(text, case=False)], order=Note.id, limit=20)
```

`contains` and `starts_with` take the text as it is: `%`, `_`, `*` and other
signs of a database are plain characters. With `case=False` (written in the
function, not an argument of the request) case does not count:

| Database | "Without case" means | An index that helps |
| --- | --- | --- |
| PostgreSQL | `lower()` of both sides, by the rules of the database's locale | `pg_trgm`: `CREATE INDEX ... USING gin (lower(title) gin_trgm_ops)`; for `starts_with` also `(lower(title) text_pattern_ops)` |
| SQLite | **ASCII letters only**: `a` finds `A`, but `ä` does not find `Ä` | none |
| MySQL, MariaDB | `LOWER()` of both sides, all letters; accents count | none |
| MongoDB | a regular expression with the option `i` | none that narrows it |
| Neo4j | `toLower()` of both sides | none |

The engine does not make these indexes; you make the one of PostgreSQL in the
database yourself. Where "none" stands, every row of the tenant is compared.

## Several databases

`[db]` is the first database, `[db.NAME]` is another one. `@db("NAME")` uses it.
`kind` says which database it is. No transaction spans two databases.

**SQLite: never open the same file with Python's `sqlite3` inside the app.** The
engine has an SQLite of its own, and two of them in one process break each
other's locks: rows can get lost. Another program may read the file.

## Where the databases differ

The same `@db` function can give another answer on another database:

| What | Which database does what |
| --- | --- |
| Spaces at the end of a text | `==`, `!=`, `in_` and links keep `"ann"` and `"ann "` apart everywhere. A key and a unique rule of MySQL and MariaDB do not: the second of the two is a conflict there, and `<`, `group` and the order take both as equal |
| Order and `<` of text | PostgreSQL sorts by the locale of the database; SQLite, MySQL, MariaDB and MongoDB sort by bytes |
| A `Decimal` in an answer | `1.50` comes back as `1.50` from PostgreSQL and as `1.5` from MySQL, MariaDB and SQLite. MySQL and MariaDB refuse more than 10 decimal places |
| A long `str` | MySQL and MariaDB hold 255 characters in a column with a key, unique rule or index, and 64 KiB in another; a longer text is refused with 422 there |
| A `datetime` | MongoDB keeps milliseconds and cuts the rest; the others keep microseconds |

## Rows a user may see: `only`

A rule of a permission can say which rows of a model it sees. It counts for the
routes and jobs that name the permission in `allow=`; [roles.md](roles.md) says
how, and where it does not count.

```python
@rule(TaskCan.MINE)
class OwnTasks:
    def only(self, task: Task, user: Caller) -> bool:
        return task.owner_id == user.user_id
```

The rule is read once, at startup. It may use the columns of its one model,
`user.user_id`, `user.tenant`, `user.permissions`, fixed values, `&`, `|`, `~`,
and rows of another model: `task.project_id.in_(find(Member.project_id,
where=[Member.user_id == user.user_id]))`. Caller values are text, so they are
compared with text or uuid columns.

- The database puts the condition into every read and write of the model. A row
  outside it is "not found". A link to such a row is "not found" too.
- Several rules on one model, and several rule sets, must all hold.
- Without a user, no comparison with the caller holds.
- A `@state` has no caller: reading a ruled model there is an error.
- A row that is written must fit the rule too, or its `after`: else 403, and nothing
  is stored ([roles.md](roles.md)).
- Refused at the start: a `remove` that would delete or change rows of a ruled
  model through `on_delete`, `put` on a ruled model, and fixed SQL that names a
  ruled table.
- A unique value or a `restrict` link can still tell that a row exists.

## Migrations

What happens to a table when you add or change a field of its class:

| Command | What happens |
| --- | --- |
| `vector2 dev` | Safe changes are written and applied. Others are named and not done. |
| `vector2 migrate` | Every connected database. `dev` writes and applies; `uat` and `release` apply the reviewed files. |
| `vector2 run` | Looks once. A database that is behind stops the start. One that a newer release has changed, also only half, gives a warning: so the release before it can be put back. |
| `vector2 db status` / `inspect` / `generate` / `apply` / `rollback` | The details, for one database. |

A change that can lose data needs `--approve DIGEST`, which `inspect` shows.
`--rename table.old=new` says that a column got a new name.

`rollback` drops only tables and fields that are empty. Stop the app first on
MySQL, MariaDB and MongoDB, which run a rollback in no transaction:

- A table that goes is first renamed to `vector2_side_NAME_...` and looked at
  there. When a row is in it, it gets its name back and the rollback is refused.
- In that moment the app finds no such table: MySQL and MariaDB answer its calls
  with an error. MongoDB reads nothing, and a write makes the collection again;
  those documents stay, and the next `vector2 migrate` says what to do with them
  when both hold some.
- A run that stopped in between is repaired by the next `migrate` or `rollback`.
- A migration that stopped half way can be finished by `migrate` or undone by
  `rollback`, also there only where nothing is lost. The very first one and one that
  renames something can only be finished.
- A single field that goes cannot be guarded so: a value that the app writes
  after the look is lost.

On Neo4j a `Ref` is also a relationship. `vector2 migrate` and `apply` keep them
with the models, and can be run again without harm:

- A field that became a `Ref` gets the relationships of its old rows. Rows whose
  value names nothing are listed and stay as they are. `migrate --plan` says how
  many would be made.
- A field that is no `Ref` any more, was renamed, or points to another model
  keeps its old relationships, and a remove of their target fails. Removing them
  needs `--approve DIGEST`, which the command shows.
- It looks at every row of such a model. `vector2 run` does not do this, also not
  with `--migrate`.

A database that already has tables but no history is taken over. Nothing is
deleted or converted then, also not with `--approve`. On PostgreSQL, MongoDB and
Neo4j, indexes and rules made by hand stay; on SQLite and MySQL an approved plan
removes them.

## Looking at rows

`vector2 db rows --json` lists the tables that the `@db` functions of the app
use; `vector2 db rows TABLE --json` gives 50 rows, the highest key first.
`--after=KEY` gives the next 50, `--tenant=ID` is needed for a table with a
tenant, and `--personal` for a table with `Person` or `Personal` marks.
`--database NAME` picks `[db.NAME]`.

It works only with the flavor `dev`, on PostgreSQL, SQLite (a file) and MySQL,
in a read-only transaction with a limit of 3 seconds. Never read: encrypted
fields, `bytes`, and columns whose name says password, secret, token, hash and
the like. This is a rule on the name: a secret under another name is shown.
Soft-deleted rows are left out. Rules of `only` do not apply, as there is no
caller.

## Bytes

`Annotated[bytes, MaxLen(n)]`: the size limit is required, from 1 byte to
8 MiB. In JSON the value is base64url, in requests and in answers.

- Only `==` and `!=` compare bytes. No sort, `in_`, group, unique rule or index.
- No default value, and no `bytes` inside a `list[...]` field.
- In a request body or parameter the same rule holds: `Annotated[bytes, MaxLen(n)]`.

## Times, durations and sets

| Python | PostgreSQL | MySQL | SQLite | MongoDB, Neo4j |
| --- | --- | --- | --- | --- |
| `time` | `time` | `TIME(6)` | text `14:30:00[.ffffff]`, which sorts right | the same text |
| `timedelta` | `bigint` | `BIGINT` | `INTEGER` | 64-bit number |
| `set[T]` | as `list[T]` | | | |

- A `timedelta` is its microseconds, so `<`, `in_`, sorting, `Min`, `Max` and
  `Sum` work, and `Task.spent + delta` adds. `Avg` of a `timedelta` and `Sum` or
  `Avg` of a `time` are refused at start. A plain number cannot be added to a
  duration.
- A `time` has no time zone. One with `tzinfo` is refused.
- A `set[T]` is stored as its values in order. As every JSON column, it is not
  compared or sorted.
- A new column of these types is an ordinary step of a migration.

## Personal data

`Person(...)`, `Personal()` and `NotPersonal()` in `Annotated` say whose rows a
model holds, for export and erase: see [userdata.md](userdata.md).

## Encrypted fields

```python
class Person(Model, tenant=True):
    id: UUID = key()
    tenant_id: str
    passport: Annotated[str, Encrypted()]
    email: Annotated[str, Encrypted(search=True)]
```

The value is sealed with AES-256-GCM and a random nonce. The tenant, the table,
the field and the key of the row are bound in: a value that is copied to another
row or column does not open. The database holds only the sealed text.

Store a key of 32 random bytes in base64:

```sh
openssl rand -base64 32
vector2 secrets set db.encryption_key --flavor release
```

For another database it is `db.NAME.encryption_key`. Without a key the app does
not start. **A lost key means lost data:** nobody can open the fields without it,
and a backup of the database does not hold it. Keep a copy of the key in a safe
place of its own, apart from the backups of the data.

Rules:

- The model needs a `UUID` or `str` key, because the key must be known before
  the row is stored. The field is a `str` without a default.
- No sort, group, `in_`, unique rule or index, and no copy to another column.
- `change` of an encrypted field needs `key == value` in `where=`; `save` has it.
- `put` and `take` cannot write an encrypted field.
- A rename of the table or of the column makes its values unreadable.
- A field that already holds plain text cannot be turned into an encrypted one.
- Use one key for at most about four billion writes, then turn it.

`Encrypted(search=True)` stores a keyed hash in the column `NAME_blind`, so that
`==` and `!=` work. **What it gives away:** who can read the database sees which
rows of one tenant hold the same text, and how often each one comes. Do not use
it for values with few choices. `==` or `!=` with `None` given as an argument is
refused; write `None` itself, or `optional(...)`.

### Turning the key

1. Make a new key. Store it as `db.encryption_key` and the old one as
   `db.old_encryption_keys` (commas between several, at most 7).
2. Restart the app. New values use the new key; old values still open.
3. Run `vector2 db turn-key`. It seals the old values again, 200 rows in each
   transaction, and can be run again after a failure.
4. Remove `db.old_encryption_keys`.

## The cache

`@cached` keeps the answers of a `@db` function in the memory of the worker. A
later call with the same input is answered without the database, and a route
that the engine answers directly also without Python.

```python
from vector2.db import cached, db, find

@cached(seconds=60)
@db
def open_tasks(self, project: int) -> list[TaskOut]:
    return find(Task, where=[Task.project_id == project, Task.done == False])
```

`@cached` stands above `@db`. `seconds` is from 1 to 86400 and has no default.

**What an answer belongs to.** The function, its arguments and the tenant. For a
model with a rule of `only`, also the rule sets, the user and the permissions of
the caller. Another tenant, or another user under `only`, never gets it.

**What clears it.** Every write of this app to a table that the function reads:
`add`, `change`, `set_many`, `save`, `remove`, `put`, `take`, the writes of modules, and the
rows that `on_delete` changes in the database. Fixed SQL of a module that names
such a table clears it too, unless every function in it is known to only read. A call inside a
`@command` that has its own transaction neither reads the cache nor fills it.

When the end of a commit is not known (the connection was lost, or the request
was cancelled), nothing of its tables is kept for the statement time limit of 30
seconds.

**How old an answer can be.**

- A write of the same worker shows at once.
- A write of **another worker** shows after at most `seconds`: each worker has
  its own memory.
- The same holds for writes of **another program** (also `vector2 migrate`,
  `vector2 db ...` and `turn-key`, which run in a process of their own), of a
  trigger or a view in the database, and of **another `[db.NAME]` entry** that points to the same
  database.
- A function that compares with the time (`now`), or answers it, keeps what was
  true when it ran, for at most `seconds`.

Choose `seconds` as the oldest answer that your users may see.

**Refused at the start**, with the name of the function: `@cached` on a function
that writes or locks rows (`lock=True`), that answers an `Encrypted()` field, or
that is no `@db` function; `@cached` below `@db`; no `seconds`.

**Limits.**

```toml
[db]
cache_bytes = 67108864   # the default, 64 MiB; 0 switches the cache off
```

- The room is for one entry in one worker. Keys count too.
- One answer takes at most 1 MiB; a larger one is not kept.
- One tenant takes at most a quarter of the room.
- What was not used longest goes first.
- Errors and refusals are never kept.

Equal calls that miss at the same moment ask the database once. When that one
fails or is cancelled, each of the others asks for itself.

**More than one worker or machine:** `[cache]` in `vector.toml` shares the
answers through Redis or Valkey and tells all workers of each write. What it
promises, and how old an answer can then be, is in [cache.md](cache.md).
