# One cache and one set of limits for all machines

`@cached` keeps answers in the memory of one worker. With 8 workers on 4
machines that is 32 copies, and a write clears only one. `[cache]` adds a second
level on a Redis 7+ or Valkey server that all of them share, and tells all of
them when a table was written. The code of the app does not change.

```toml
[cache]
kind = "redis"                       # Valkey too
url = "rediss://cache.internal:6379" # or host = "...", port = 6379, tls = true
prefix = "shop"                      # required: one for each app and environment
# user = "app"
# check = 1              # seconds a worker trusts what it knows, 0 to 60
# max_value = 262144     # largest answer kept on the server, in bytes
# timeout = 0.05         # longest one command holds a request, in seconds
# ca_file = "ca.pem"
```

The password is a secret: `vector2 secrets set cache.password --flavor release`.
TLS is on for every host but this computer, and a password is never sent without
it. Without `[cache]` nothing changes.

`vector2 check` looks at the settings. `vector2 doctor` connects to the host and
port (it opens no secret, so it does not log in). `/metrics` of `pulse` shows
`vector2_cache_hits_total`, `..._misses_total` and `..._fallbacks_total` for each
worker (and `vector2_rate_fallbacks_total` with shared limits), and
`vector2 pulse` shows their sum.

**Redis holds data of your app.** The kept answers are readable there. Protect
the server like the database: its own login, TLS, no public address. Two apps or
two environments that use one server need different `prefix` values: they would
otherwise clear each other's answers, and two that name their databases the same
way could read them.

## Reading

Memory of the worker, then the server, then the database. What the database
says goes into both. Equal calls that arrive together ask once. An answer larger
than `max_value` (or 1 MiB) stays in memory only. A cached function never reads
from a replica.

## What clears an answer

Everything that clears it in memory ([database.md](database.md), "The cache"):
a write of this app to a table that the function reads, also by a module, by
`on_delete`, or by a transaction of a `@command`. Each table has a random token
on the server. A write gives it a new one after its commit, and an answer counts
only while the tokens are those from before its database read. So a read that
started before a write can never be given after it.

A write marks its tables on the server before its commit. While the mark stands,
no worker keeps or gives answers of those tables. If the worker dies, or nobody
knows whether the commit arrived, the mark runs out after the statement time
limit plus 5 seconds and the table gets a new token.

`userdata erase` also removes the kept answers of the database from the server.

## How old an answer can be

- **The worker that wrote:** not old at all.
- **Other workers and machines:** they learn of a write by a message, within
  milliseconds. Without the message, at most `check` seconds after the commit
  (plus the time of one command, at most `timeout`).
- **`check = 0`:** every call asks the server, also a memory hit.
- **A writer that cannot reach the server** (a broken network between one
  machine and Redis, or Redis down for that machine only): the others cannot be
  told and may give the old answer until the writer reaches the server again, at
  most `seconds`. The writer sends what it owes as soon as it can. A worker that
  is stopped before that leaves the others at most `seconds` behind.
- **Writes of other programs**, `vector2 migrate` and SQL by hand: as without
  `[cache]`, at most `seconds`.
- **A Redis failover that loses its last writes** (asynchronous replication) may
  bring back an old token: at most `seconds`.

No answer is ever older than `seconds`: one taken from the server keeps only the
rest of its life.

## When the server is slow, gone or emptied

A command waits at most `timeout`. After a failure nothing is asked for one
second, then one call tries again. The request goes on with memory and database,
and memory answers then live at most `check` seconds. The log gets one line when
it starts and one when the server is back. A write does not fail because of
Redis.

An emptied server, or one that evicted some keys, only misses: a lost token is
made anew, never counted again from the start. Any `maxmemory-policy` is safe for
answers; prefer a `volatile-*` policy or `allkeys-lru` with room to spare, since
an evicted mark only matters for a writer that died.

Redis Cluster is not supported.

## The cost of one call

| Case | Trips to Redis | Trips to the database |
|---|---|---|
| Memory hit, tables asked less than `check` ago | 0 | 0 |
| Memory hit, older | 1 | 0 |
| Redis hit | 1 (2 if the tables were not asked for `check`) | 0 |
| Miss | 1 or 2, and one store that nobody waits for | 1 |
| Server taken to be away | 0 | as without `[cache]` |
| A write | 2: the mark before the commit, the token after it | as before |

## Request limits for all machines

`rate=` counts for each caller (or address) in the memory of one machine, so 4
machines allow 4 times as much. With

```toml
[limits]
rates = "redis"
```

and `[cache]` as above, the counters are on the server and all machines count
one allowance. The default is `rates = "local"`.

A worker reserves a twentieth of the allowance at a time and counts it down by
itself, and it remembers a refusal until the window ends. So most requests need
no trip:

| Request | Trips to Redis |
|---|---|
| From a reserved part, or already refused | 0 |
| The first of a part, or the first refusal | 1 |

- **Never over the limit** while the server works and keeps its counters: what
  is reserved is counted there.
- **Early refusal:** a part that one worker reserved and did not use is not
  given to another. With W workers in all, a caller can be refused up to
  (W - 1) x (part - 1) requests early, where a part is the limit divided by 20,
  at least 1. A limit below 40 has a part of 1: exact, one trip for each request
  that passes. Requests that arrive while a question for the same caller is
  under way make a trip each and reserve only themselves.
- **Server away or too slow:** the counters of the machine decide, as without
  `[limits] rates`. In that window a caller can get up to one more full limit on
  each machine. Nothing is ever allowed without a limit, and nobody is refused
  because Redis is gone. One log line.
- **Server emptied:** the windows start again, so up to one more full limit.
- A request that needs a trip runs after the answer of the server, at most
  `timeout` later. A live session over its limit is closed after its upgrade,
  not refused before it.
- `tenant_rate` and the other numbers of `[limits]` are still for each worker.
