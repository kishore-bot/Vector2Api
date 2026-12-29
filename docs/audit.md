# The audit log

`audit=True` on a model writes every added, changed and removed row to a log, in
the transaction of the change. PostgreSQL 13 or newer.

```python
class Order(Model, tenant=True, audit=True):
    id: int = key()
    total: int
```

Then run `vector2 migrate`. It makes the tables `v2_audit` and `v2_audit_heads`
and the triggers. Until then, a write of a marked model fails and names the
function `v2_audit_run_vector2_migrate_...`.

## What an entry holds

The time, the tenant, the model, the key, the action (`add`, `change`, `remove`; `set_many` is a `change`),
the user of the caller, and the changed fields before and after. A soft removal is
`remove`. An `Encrypted()` field is shown as `"[encrypted]"`, never its value. A
rollback leaves no entry. There is no request id.

Because triggers write it, rows that a cascade removes, and writes of fixed SQL,
are logged too. Those outside a request have no user.

## Proof that nothing was changed

Each tenant has a chain: every entry holds the hash of the one before it. The
chain is locked at COMMIT, after all other locks.

```
vector2 db audit verify [--tenant T]
vector2 db audit list [--tenant T] [--model M] [--key K] [--since TIME] [--until TIME] [--limit N]
```

`verify` exits with 3 and names the first entries that do not hold: a changed,
blanked or removed entry, or missing newest entries. Someone who can rewrite both
tables as their owner can rebuild a chain. Keep the output of `verify` elsewhere
to see that.

Give migrations their own database user (`migrate_user`). The user of the app
then cannot read or change the log tables. It may only call the functions that
open a write, erase a person and export a person, so whoever has its password can
read or blank the entries of a person it names. The database refuses every change
and removal of an entry for the owner too, unless it switches the triggers off.

## Erase of a person

`userdata` exports the person's entries as `db.v2_audit`. An erase writes no
values of the removed rows into the log, blanks the user's name on what they did,
and blanks the values of every entry of a row that was theirs. Each entry keeps a
salted hash of what it held, so the chain still holds, and an `erase` entry names
what was blanked.

Not reached: rows that only belong to a person through a `Ref` to a row of theirs
and that were removed before the erase.

## What it costs

Nothing for an app without `audit=True`. A write of a marked model sends one more
statement in the same trip. The triggers then add rows in the database, and COMMIT
chains them while the tenant's chain is locked: writers of one tenant commit one
after another. A change of 10,000 rows took about 2 seconds on a development
machine.

Also to know:

- A migration that changes what is audited renames the function that opens a
  write. Instances of the old version fail each audited write until they restart.
- A blanked entry is checked as a whole. After the name of a user was erased from
  an entry, blanking its values by hand is not noticed.
- `vector2 db turn-key` adds one entry for each row it seals again.

Removing `audit=True` and running `vector2 migrate` removes the triggers. The
entries stay.
