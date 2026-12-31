# PostgreSQL read replicas

Add physical streaming standbys to a PostgreSQL entry.

```toml
[db]
kind = "postgres"
name = "app"
user = "app"
replicas = ["standby.example", "other.example:5433"]
replica_max_lag = 1.0
```

Use `@db(replica=True)` on an uncached read-only method. Reads that run within
a command, a stream, a database transaction or an unproven request scope use
the primary. Simple direct reads can still run without Python. Reads through
the Python interface use a standby only when every enclosing handler is
read-only.

The PostgreSQL driver samples the primary's flushed WAL and the standby's
received and replayed WAL in the background. It excludes unavailable standbys,
standbys without a streaming receiver, and standbys whose unreplayed samples
are older than the limit. The primary answers while no eligible standby is
available, including on the first opted-in call before sampling completes.
One read stays on one connection. A failed standby attempt is repeated on the
primary. Checkout may take up to 250 ms, and standby execution is limited to
the smaller of one second and the database statement timeout. The app request
deadline still applies. Configure only physical standbys of the same cluster and database.

With [`row_security = true`](row-security.md) every read of a table with a tenant
goes to the primary: `replica=True` there does nothing, and the start logs a
warning that names the method.

Ordinary reads keep using the primary, and a configured standby is never used
for a write. The lag setting is in seconds and measures sampled WAL progress from the start
of the primary probe. Zero keeps every read on the primary.
Read from the primary when you need the current committed value.
