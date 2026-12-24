# 05 Engine: low-level design

Phases: P03 (transport, admission, shutdown), P04 (async driver), P10 (limits), P11 (multicore). All sizes are **targets**, tuned by measurement.

## 1. Threads

| Thread group | Count | Holds GIL | Job |
| --- | --- | --- | --- |
| Net (Tokio) | 1 per core, per process | Never | UDP recv/send, QUIC, HTTP/3, routing, validation, JSON, native lane, timers |
| Py driver | 1 per process (GIL build) | Yes | The asyncio loop. Starts handlers in batches and runs their bodies |
| Blocking pool | bounded, default 4 | Per call | `@on(blocking)` functions, file I/O |
| CPU pool | bounded, default = cores | Per call | `@on(cpu)` functions |
| Database (Tokio) | 1 per process, only with `[database]` | Never | The connection pool, statements, rows. For pages also their JSON (P19) |

Rule: Net threads never touch Python. They talk to the Py driver only through bounded channels.

## 2. Data structures

| Name | Shape | Owner | Notes |
| --- | --- | --- | --- |
| `Plan` | Immutable, `Arc<Plan>`: radix router, schema table, injection graph | Runtime | Swapped atomically on reload. Old plan lives until its last request ends |
| `ReqSlab` | Slab of `ReqSlot`, index plus generation | Net thread | Fixed capacity = max_inflight. No allocation on the hot path |
| `ReqSlot` | state, stream id, cancel flag (`AtomicBool`), deadline handle, arena, Py coroutine ref | Net thread | State: Parsed, Admitted, Running, Done, Cancelled |
| `Arena` | Bump allocator per request, default cap 64 KiB, grows to a hard cap | `ReqSlot` | Freed in one step at Done |
| `Inbox` | Bounded queue, capacity = `Limits.max_queue` (default 4096), plus an `eventfd` the asyncio loop watches | Py driver | Full means shed load. Only the first message after an empty queue costs a wake-up |
| `BufPool` | Fixed-size response buffers (default 16 KiB), free list | Net thread | Large bodies stream in chunks |
| `TimerWheel` | Hashed wheel for deadlines | Net thread | One entry per request deadline |

Generational index: a late event for a finished request finds a stale generation and is dropped.

## 3. Request life

1. Net: QUIC stream opens, HTTP/3 headers decoded, route found.
2. Net: admission check (section 6). On failure, answer 503 now.
3. Net: auth and validation in Rust, including the JSON body. On failure, answer 400, 401, 403 or 415. No Python runs. The Py driver later builds the dataclasses from the checked values.
4. Native lane: in memory, the plan runs and the JSON is written on Net. A page (P19) goes to the database thread, which runs the query and writes the JSON from the bytes that PostgreSQL sent. If the request is dropped, the task is aborted and PostgreSQL gets a cancel request. Done.
5. Python lane: push the call to the `Inbox`.
6. Py driver: runs the handler (section 4). Rust turns the result into JSON on this thread, because it reads Python objects.
7. The bytes return to Net by channel. Net sends them and frees the slot.

## 4. Async driver

There is one mode. Every async handler is a real `asyncio.Task` with `eager_start=True`, and Rust creates it.

| Handler | What happens |
| --- | --- |
| Plain `def` | Called once in a context of its own. Returns a value |
| `async def` that never waits | Runs to its end inside the Task constructor. The loop schedules nothing |
| `async def` that waits | Parked by asyncio. A done-callback written in Rust answers the request |

Measured cost per call in P04 (no server, one CPU): plain function 0.02 us, stepping by hand 0.19 us, eager Task 0.41 us, normal Task 0.89 us, eager Task with one wait 1.20 us.

**Why stepping by hand was dropped.** The first design had a second, "direct" mode where Rust calls `coro.send(None)` itself. It saves about 0.2 us, but `asyncio.current_task()` is empty there, so `asyncio.timeout` and most libraries fail. Developers would have to know which mode they are in. 0.2 us is not worth that.

**Contexts.** Each request gets its own `contextvars` context, so a variable set by one request is never visible to the next one.

## 5. GIL handling

- The asyncio loop holds the GIL and starts up to 32 waiting requests per turn. Then other asyncio work gets its turn.
- Rust work inside a call (JSON, DB wait) uses `Python::detach` so other Python threads run.
- Net threads never acquire the GIL. A bug that does so is a release blocker. Tested by a debug assertion on thread name.
- Reference counts: `Py<T>` handles drop only on the Py driver thread. Net sends an `Owned` token that the driver drops. This avoids the GIL on drop.
- Free-threaded 3.15t was tried in P11 and is not used. Four threads handled about as many calls as one, because they share the same objects, and the process needed twice the memory. Several cores are used by several processes (section 11).

## 6. Bounded admission

Every queue and count has a hard limit. No unbounded queue exists anywhere.

| Limit | Default | On exceed |
| --- | --- | --- |
| `max_connections` | 10,000 | Refuse new QUIC connections. From half of it, clients must prove their address first. Also an upper bound for TCP |
| `tcp_connections` | 1,024 | Refuse new TCP connections (HTTP/1.1, HTTP/2, WebSocket, SSE). The smaller of this and `max_connections` counts. Counted in the metrics, one log line per minute |
| `tcp_connections_per_address` | 256 | Refuse TCP connections from one address (an IPv6 /64 is one). Same counting |
| `max_streams_per_connection` | 100 | QUIC stream limit |
| `max_inflight` requests | 1,024, the last sixteenth only for essential routes | 503 |
| `max_queue` (calls waiting for Python) | 4,096 | 503 |
| `max_wait` (time a call waits for Python) | 5 s | 503, the handler never starts |
| `max_memory` (RAM of the process) | none | 503, except for essential routes |
| `@unit(max_inflight=...)` | none | 503 for that unit only |
| `tenant_inflight` | none | 429 for that tenant only |
| `tenant_rate` per second, `tenant_burst` at once | none, 20 | 429 with the time to wait in `retry-after` |
| Body, headers | 1 MiB, 16 KiB | 413, 431 |
| `request_deadline` | 30 s | 504 and cancel |

- **Order:** server, path, login, tenant, unit, then path and query values. So a refused request costs little, and one without a login never counts against a tenant.
- **Cost:** one atomic step per check, no lock. A route without limits does none of them.
- **A place is held until the response has been sent.** A stream holds it as long as it runs.
- **Rate:** the generic cell rate algorithm. It stores one number per tenant, the time when the next request would be on schedule.
- **Essential routes** (`@query(essential=True)`, for example a health check) go to the front of the queue and have places of their own.
- Why `max_wait`: a queue that only has a length lets every request wait until its client has given up. With a time limit, the ones that are answered are answered in time.
- Tenants are known from the token list for now. P24 and P25 bring tenants that appear at run time.

### Calls to other services

```python
payments = Breaker("payments", timeout="2s", limit=20)

async with payments.call():
    receipt = await client.pay(order)
```

When too many calls fail in the last 10 seconds, the breaker opens. Calls then raise `Unavailable` (503) at once, and the service can recover. After a pause one call goes through as a trial. Success closes the breaker. Failure doubles the pause, up to a minute. A `VectorError` raised inside is an answer, not a failure.

## 7. Cancellation

Triggers: QUIC `RESET_STREAM` or `STOP_SENDING`, connection loss, deadline, shutdown.

1. Transport emits `StreamGone(stream_id)`. Net finds the slot by stream id.
2. Net sets `cancel = true` and fires `CancelToken` for the request scope.
3. The Py driver calls `Task.cancel()`. A call that has not started is removed from the queue and never runs. Child scopes and DB calls get the same token. A PostgreSQL call sends a cancel request on a side connection.
4. `finally` blocks run. A `command` transaction rolls back. A lease that is still inside a transaction is rolled back on the database thread before the pool gives it out again.
5. Grace period (target 100 ms). A coroutine that still runs is marked `leaked`, counted, and reported. It is not killed (Python cannot do that safely).
6. Slot freed. Late results are dropped by the stale generation check.

Rule: a cancelled request never writes a response.

## 8. Shutdown drain

| State | Action |
| --- | --- |
| Running | Normal |
| Draining (SIGTERM or `shutdown()`) | Stop new connections. Send HTTP/3 GOAWAY. Finish in-flight streams. Reject new streams. Deadline `drain` (target 10 s) |
| Stopping | Cancel remaining scopes. Grace 2 s |
| Closing | Send `CONNECTION_CLOSE`. Stop Net threads. Stop pools. Join threads |
| Stopped | Run Python finalizers. Exit code 0 if drain finished, 1 if requests were cancelled |

Shutdown is idempotent. A second signal skips drain.

## 9. C23 ABI ownership rules

Header: `native/include/vector2.h`. Plain C23, `extern "C"` for C++.

1. Every struct starts with `uint32_t abi_version; uint32_t size;`. The callee rejects an unknown version or too small size.
2. Return `v2_status` (int). No exceptions or panics cross the boundary. Rust uses `catch_unwind`. C++ functions are `noexcept`.
3. Strings and buffers are `(const uint8_t* ptr, size_t len)`. Not NUL terminated.
4. **Input** memory: owned by the caller and valid only for the call. The callee copies what it keeps.
5. **Output** memory: allocated by the callee with `v2_alloc`, freed by the caller with `v2_free`. Never `free()` directly.
6. Handles are opaque `v2_handle`. Created by `*_new`, destroyed by `*_free`. Double free returns an error, no crash.
7. No Python objects cross the ABI.
8. Each function documents its thread rule: `any-thread`, `one-thread` or `net-thread-only`.
9. Callbacks are `nounwind` with a `void* user` pointer. They must not block.
10. Add fields only at the end. A breaking change bumps `abi_version`.

Tests: ASan and UBSan on C and C++ ([START.md](START.md)). P01 proves the call path. P43 publishes the SDK.

P43 extensions export `v2_extension_entry`. The descriptor begins
with the exact packed ABI version and size. A descriptor may append
fields. The host checks the current prefix and keeps the library
alive as long as the function pointer is callable. Extension input
and callback slices are borrowed for the call. The host copies all
output into its own allocation, so the extension's allocator stays
private. The C++ wrapper catches exceptions. The Rust export macro
catches unwinding panics and returns a status. Extensions are trusted
code with full process privileges, including their load and unload
hooks. Their calls use the any-thread ABI and remain synchronous.

## 10. Failure cases

| Failure | Result |
| --- | --- |
| Handler raises | Typed error response. Slot freed |
| Handler never returns | Deadline fires, cancel, 504 |
| Py queue full | 503 at admission |
| Client resets stream | Section 7 |
| UDP blocked | Startup or client error says so. No silent fallback |
| Panic in Rust task | Caught. Request gets 500. Counter raised. Process stays up |
| Plan reload fails | Old plan stays. Error printed |
| Out of memory budget | Shed load. Report |
| Client vanishes without closing (crash, lost network) | Noticed at `idle_timeout` (default 30 s), then section 7 |

## 11. Several cores

Python runs handlers on one core per process. `app.run(workers=4)` starts four processes that share one UDP port.

| Question | Answer |
| --- | --- |
| Who gets a packet? | The kernel decides. A filter of seven steps reads the first byte of the QUIC connection ID, modulo the number of workers. It needs no special rights |
| Why not by address, as usual? | A phone that changes from Wi-Fi to mobile data keeps its connection, but its address is new. By address it would reach a process that does not know it |
| How does the ID lead to its worker? | Each worker gives out random IDs whose first byte carries its number. A new client makes up its first ID, so new clients spread evenly |
| What does a worker run? | The same program from the top, with its own objects. Nothing is shared, so what must be common belongs in the database or the cache |
| Who watches them? | The process that called `run` becomes a small supervisor. It holds the sockets, so clients that arrive while a worker is replaced wait and are not lost |
| A worker dies | It is replaced at once. If it keeps dying, the pause grows from 0.1 to 5 seconds. Its clients learn it with their next packet (stateless reset) and connect again |
| A worker cannot start at all | The program ends with code 1 |
| The supervisor dies | The workers finish their requests and end |
| Stop | SIGTERM or Ctrl+C: finish what is running. A second one cuts off, a third one kills. SIGTERM to all processes at once, as systemd does it, counts as one |

Limits:
- `Limits` count per worker. With four workers, a tenant with many connections can reach up to four times its `tenant_rate`.
- During the pause of a worker that keeps dying, new clients that belong to it wait.
- A full TLS handshake is needed when a client comes back to another worker.
- At most 64 workers.
