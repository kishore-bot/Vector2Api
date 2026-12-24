# 06 Coroutines

Kotlin ideas in Python. All of this works since P09, unless a line says otherwise. Engine details are in [05-engine.md](05-engine.md).

## Mapping

| Kotlin | Vector2API | Rule |
| --- | --- | --- |
| `coroutineScope` | `scope()` | Children finish before the scope ends. One failure cancels the rest |
| `supervisorScope` | `scope(isolate=True)` | One failure does not cancel the others |
| `withTimeout` | `deadline="2s"` | Passed to every child and database call |
| `Dispatchers.Default/IO` | `@on(cpu)`, `@on(blocking)` | Bounded pools. Blocking the main loop is detected and reported |
| `Flow` | `Flow[T]` | Cold stream. Operators: `filter`, `map`, `buffer(n)`, `take`, `collect`, `combine`, `zip`, `merge`, `debounce`, `distinct`, `flat_map_latest`, `on_each`, `catch`, `retry` |
| `StateFlow` | `StateFlow(initial)` | A value and its changes. Equal values are not sent again. A slow listener skips to the newest |
| `SharedFlow` | `SharedFlow(replay, buffer, overflow)` | One source, many listeners. Bounded per listener and in number. Overflow drops or waits |
| `Sequence` | `seq(items)` | Lazy, for data that is already there. Same operator names as `Flow`. Built on Python generators |
| `Channel` | `channel(n)` | Bounded. Slow reader slows the writer |
| `GlobalScope` | Not available | Long work must be a `@job` ([P35](PHASES.md)) |
| `launch` / `async` | `s.start(coro)` returns a handle with `.value` | Only inside a scope |

## Scope rules

1. A scope owns its children. It cannot end while a child runs.
2. Failure in a child cancels siblings (default) and re-raises in the parent. With `isolate=True`, the failure is kept in that child's handle.
3. Cancel travels down: parent to children, to DB calls, to Flow stages.
4. Cleanup (`finally`) always runs. Cleanup code may use `await shield(work, "2s")` for short, bounded work. The cancellation goes on after it.
5. A deadline is absolute time. Children get the remaining time, never more than the parent.
6. A request is the root scope. When the QUIC stream is reset, the root scope is cancelled ([05 section 7](05-engine.md)).
7. Errors from several children are grouped in one `ScopeError` with all causes.

## Interfaces

```python
async with scope(deadline="2s", isolate=False) as s:
    h = s.start(work())                    # h.value after the scope, await h.result() inside
    s.cancel()                             # cancels all children

async with scope() as s, channel(10) as lines:   # room for 10 items, closed at the end
    s.start(write(lines))                  # async for line in lines
    await lines.send("first")              # waits while the channel is full

ticks = Flow(clock).filter(is_open).map(load).buffer(64)   # clock: async def with yield
async for tick in ticks: ...

names = seq(orders).filter(is_open).map(name_of).take(10).collect()

@on(blocking)                              # or @on(cpu), or a Pool of your own
def read_report(path: str) -> bytes: ...
data = await read_report("q3.pdf")
```

## Streams to the client

```python
@stream                                    # GET /orders/changes
def changes(self) -> Flow[Order]:
    return self.feed.orders().filter(is_open)
```

- A `@stream` method returns a `Flow`, or is an `async def` with `yield`.
- Format: one JSON value per line (`application/x-ndjson`), or server-sent events when the client explicitly accepts `text/event-stream` with positive quality.
- Items go into one buffer per request. The network drains it together. The source waits after the buffer reaches 64 KiB. Each SSE frame is at most 64 KiB including the prefix and terminator, so queued SSE data stays below 128 KiB.
- An error before the first item is an ordinary error answer. After that the stream is broken off, so it never looks complete, and the error is logged.
- The response starts with the first item, or after 1 second without one. The request deadline ends there. Writes have a `write_timeout` and SSE streams end after one hour.
- A quiet stream sends an empty line (an empty comment in events) after a third of `idle_timeout`, so the connection stays open. Readers of lines must skip empty ones.
- When the client leaves, the method is cancelled and its `finally` runs. `request` resources close after it.
- At shutdown a stream gets the normal `drain` time. One without an end is cut off then, and counts as cut off.

## Pools

| Pool | Size | For |
| --- | --- | --- |
| main (asyncio loop) | 1 thread | Handlers. They must not block |
| `blocking` | 4 threads, 64 waiting | Blocking libraries, files |
| `cpu` | One process per core, 64 waiting | Calculations. Python threads cannot share them out |
| `Pool("reports", size=2, queue=20)` | Yours | Work that may get stuck, so that it cannot take the threads of everything else |

- Pools start on first use. A full one raises `Overloaded` (503).
- `cpu` copies arguments and results to another process. The function must be at the top of a module. Every worker process loads your module, so it costs memory. When a worker dies, the next call gets new ones.
- Python cannot stop a running function. A cancelled caller goes on at once, and the function keeps its place in the pool until it returns.

## Blocking calls are found

A watchdog asks the loop for an answer four times a second. When none comes within `Limits.slow_step` (0.1 s), it logs the line of your code where the loop is stuck, at most once a minute per line. Short blocks are found only sometimes, but code that blocks often is found soon. It costs nothing per request, which measuring every step would.

## Limits

- No queue without a limit. `buffer(n)` and `channel(n)` need `n`. `collect()` stops with an error after 10,000 items, unless you give a limit.
- `break` in an `async for` closes the source soon, but not at once. Use `contextlib.aclosing` when it must be closed before the next line. The operators and `@stream` do that themselves.

## Interaction with asyncio

- A handler is a real `asyncio.Task` ([05 section 4](05-engine.md)), and so is every child of a scope. Cancel maps to `Task.cancel()`.
- `asyncio.timeout`, `TaskGroup`, `to_thread`, streams and libraries on top of them (tested with `anyio`) work inside handlers and scopes.
- A scope does not see a task that a library starts with `asyncio.create_task`. Start work with `s.start` so that it ends with its scope.

## Hot flows (P80)

`StateFlow` and `SharedFlow` live in one process, each listener has its own bounded queue, and a source is owned by a scope (`flow.share(s)`, `flow.state(s, initial)`). The source is cancelled when the scope body ends. Operators on `Flow` follow the same rules as the cold ones. A `@stream` route may return a `SharedFlow` or `StateFlow`. Rust then fans the items out, encoding each item once. Full table and examples: [Coroutines and Flow](../dev/coroutines-and-flow.md).

## Tests

`tests/test_scope.py`, `test_flow.py`, `test_flow_shared.py`, `test_flow_ops.py`, `test_flow_docs.py`, `test_pools.py`, `test_stream.py`, and the stream tests in `crates/v2-transport/tests/http3.rs`. Cancelling a database call is tested in P17.

## Not built

Structured concurrency across processes, and actors. Not planned.
