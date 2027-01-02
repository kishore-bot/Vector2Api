# Locks

Install `locks` and a database module, add both to `[modules] use`, and run
`vector2 migrate`. Inject `Locks` into a unit and enter a lock in a signed-in route
or in a job.

```python
from vector2 import command, unit
from vector2.locks import Locks

@unit
class Reports:
    locks: Locks

    @command(path="/report")
    async def report(self) -> int:
        async with self.locks.hold("report", seconds=30, wait=5) as held:
            return held.fence
```

Locks are per tenant, so the caller must be signed in. Set `global = true` in
`[locks]` to share each name across tenants. Then a scheduled job, which has no
caller, can take a lock too. Set `database` there to use a named database entry. Acquire the lock
before starting long work. Lock names are limited to 256 bytes, leases last 1 to
3600 seconds, and a wait for a held lock is limited to 60 seconds. In one process only the
first who waits for a lock asks the database, ten times a second; the others stand in line
behind it, first come, first served.

The database clock decides when the lease ends. The context renews it while
running. If renewal fails or the lease is lost, the context cancels the task
and raises `LeaseLost`. Cancellation is cooperative. For external writes,
make the receiving system reject fencing numbers smaller than the last one it
accepted. Keep lock names from a fixed set so their fencing records can stay.
On SQLite a long write transaction can block renewal on the same database
entry. Use a separate entry or a database with concurrent writers for that work.
