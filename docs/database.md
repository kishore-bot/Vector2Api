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
- A field is `int`, `float`, `str`, `bool`, `bytes`, `date`, `datetime`, `UUID`,
  `Decimal` or a `list[...]` (stored as JSON).
- `key()`, `now()` and `version()` are filled by the database.
- With `tenant=True` the engine adds the tenant of the request to every
  statement. A request without a tenant is refused.
- `Ref`, `Unique`, `Index`, `Searchable`, `Deleted` stand in `Annotated`.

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
`find`, `page`, `group`, `count`, `add`, `save`, `change`, `remove` and `check`.
In a `@command` the calls of one database share one transaction.

## Several databases

`[db]` is the first database, `[db.NAME]` is another one. `@db("NAME")` uses it.
`kind` says which database it is. No transaction spans two databases.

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
- `add` does not check the new row against the rule.
- Refused at the start: a `remove` that would delete or change rows of a ruled
  model through `on_delete`, `put` on a ruled model, and fixed SQL that names a
  ruled table.
- A unique value or a `restrict` link can still tell that a row exists.

## Migrations

| Command | What happens |
| --- | --- |
| `vector2 dev` | Safe changes are written and applied. Others are named and not done. |
| `vector2 migrate` | Every connected database. `dev` writes and applies; `uat` and `release` apply the reviewed files. |
| `vector2 run` | Looks once. A database that is behind stops the start. |
| `vector2 db status` / `inspect` / `generate` / `apply` / `rollback` | The details, for one database. |

A change that can lose data needs `--approve DIGEST`, which `inspect` shows.
`--rename table.old=new` says that a column got a new name.

A database that already has tables but no history is taken over. Nothing is
deleted or converted then, also not with `--approve`. On PostgreSQL, MongoDB and
Neo4j, indexes and rules made by hand stay; on SQLite and MySQL an approved plan
removes them.

## Bytes

`Annotated[bytes, MaxLen(n)]`: the size limit is required, from 1 byte to
8 MiB. In JSON the value is base64url, in requests and in answers.

- Only `==` and `!=` compare bytes. No sort, `in_`, group, unique rule or index.
- No default value, and no `bytes` inside a `list[...]` field.
- In a request body or parameter the same rule holds: `Annotated[bytes, MaxLen(n)]`.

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

`@cached` is not available yet. An app that uses it does not start. Every read
asks the database.
