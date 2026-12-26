# Coroutines and Flow

Kotlin's `Flow`, `StateFlow` and `SharedFlow`, in Vector2API. The rules of
scopes and cancellation are in [06-coroutines](../project/06-coroutines.md).

Every flow here lives in **one process**. With several workers, each worker
has its own flows. Use the framework's events (see [background](background.md))
to send things between workers.

## Kotlin to Vector2API

| Kotlin | Vector2API | Notes |
| --- | --- | --- |
| `flow { }` | `Flow(source)` | Cold. Each reader starts it again |
| `StateFlow(v)` | `StateFlow(v)` | `.value`, `.update(fn)`. Equal values are not sent again |
| `MutableSharedFlow(replay, extraBufferCapacity, onBufferOverflow)` | `SharedFlow(replay, buffer, overflow)` | `overflow` is `"drop_oldest"`, `"drop_newest"` or `"wait"` |
| `emit` / `tryEmit` | `await emit(x)` / `try_emit(x)` | `emit` waits only with `"wait"` |
| `shareIn(scope, ...)` | `flow.share(scope, ...)` | Stops when the scope body ends |
| `stateIn(scope, ...)` | `flow.state(scope, initial)` | Same rule |
| `combine` | `a.combine(b, fn=...)` | Both sides must emit once |
| `zip` | `a.zip(b)` or `a.zip(b, fn=...)` | Ends with the shorter side |
| `merge` | `a.merge(b)` | Ends when both end |
| `debounce(ms)` | `a.debounce(seconds)` | Seconds, not milliseconds |
| `distinctUntilChanged()` | `a.distinct()` or `a.distinct(key=...)` | Neighbours only |
| `flatMapLatest` | `a.flat_map_latest(fn)` | The older inner flow is cancelled |
| `onEach` | `a.on_each(fn)` | `fn` may be async |
| `catch { }` | `a.catch(fn)` | `fn(error)` returns items: a flow, an async iterable or a list |
| `retry(n) { }` | `a.retry(n, when=..., wait=...)` | Never retries a cancel |
| `Flow.collect` | `async for` or `await a.collect()` | `collect` has a limit (10,000) |

Where Python forces a difference:

- `SharedFlow` and `StateFlow` are closed with `close()`. Kotlin's never end.
- A listener is `async with shared.subscribe() as sub`. `sub.missed` says how
  many items it lost. Kotlin has no count.
- `zip` and `merge` take one other flow, so their types stay exact. Chain
  them for three.
- Listener and buffer sizes are always set. There is no unbounded queue.
- `catch` logs the error and needs an explicit answer, so an error is never
  dropped silently.

## StateFlow

```python run
from vector2 import StateFlow

page = StateFlow("home")
page.value = "cart"
page.update(lambda name: name.upper())   # "CART"
assert page.value == "CART"

async def watch():
    async for name in page:               # "CART" first, then every change
        print(name)
```

A slow listener skips to the newest value. There is no queue.

## SharedFlow

```python run
from vector2 import SharedFlow

bus = SharedFlow(replay=1, buffer=64, overflow="drop_oldest", max_listeners=100)
await bus.emit("order-1")

async with bus.subscribe() as sub:        # the replay gives "order-1" first
    first = await anext(sub)
    assert first == "order-1"
    assert sub.missed == 0                 # items this listener lost
    bus.close()                            # listeners stop after what they hold
```

- Every listener gets every item, except what `overflow` drops.
- `max_listeners` (1,000 by default) stops more listeners with `TooManyListeners`.
- `close()` ends the flow. Listeners get what they hold, then stop.

## Inside a scope

Never start a source with a bare task. Start it in a scope, so it ends with
the scope:

```python
# Not run: needs a real source (`ticker_flow`) and a real page (`page`).
from vector2 import scope

async with scope() as s:
    prices = ticker_flow.share(s, buffer=16)   # the source is a child of s
    name = page.state(s, "home")
    first = await prices.take(1).collect()
# the source is cancelled here, and prices is closed
```

## Operators

```python run
from vector2 import Flow

async def clicks():
    for n in range(5):
        yield n

total = await Flow(clicks).distinct().map(lambda n: n * 2).collect()
assert total == [0, 2, 4, 6, 8]

pairs = await Flow(clicks).zip(Flow(clicks), fn=lambda a, b: a + b).collect()
assert pairs == [0, 2, 4, 6, 8]
```

`map`, `filter`, `on_each` and `distinct` look at one item at a time. One loop
runs a whole chain of them, so a longer chain costs little more than your own
functions. The other operators run a generator each.

## Errors and cancel

- An error in a source reaches the reader after the items before it.
- `catch(fn)` handles an `Exception`. A cancel is never caught.
- `retry(times, when=..., wait=...)` reads the flow again from the start.
  Items already sent are not sent again.
- Leaving a loop early, or a cancel, closes every source at once. Their
  `finally` blocks run.

## Streams to clients

A `@stream` route can return a `SharedFlow` or `StateFlow` directly:

```python
@stream
def feed(self, caller: Caller) -> SharedFlow[Item]:
    return flows[caller.tenant]        # the same auth and tenant checks as any stream
```

- The item is encoded to JSON once, in Rust, and only when some listener or the
  replay needs it. Every listener gets the same bytes, so no Python runs per
  listener and item. NDJSON and SSE both work.
- Each listener queues up to `max(replay, buffer)` items. `overflow` works as above.
  A `StateFlow` sends the newest value first, then only the newest changes.
- A listener takes the replay when it joins, not when it subscribes.
- A client that leaves is removed at once. Idle connections get the usual
  keep-alive line.
- `max_listeners` is one limit for Python listeners and `@stream` listeners
  together. A listener over the limit gets `503` with `E_OVERLOAD`.
- `overflow="wait"` stays in Python: each listener runs its own generator, so
  it is slower. Use `drop_oldest` or `drop_newest` for many listeners.
- Every listener is an open request, so `Limits.max_inflight` counts it. With the
  default of 1,024 one server takes 960 listeners and answers the next one with
  `503`. Raise it for more. Server-sent events and WebSocket have their own, lower
  limit: [`Limits.max_live`](routing-and-web.md#live-connections), 64. Each client address may open at most
  `tcp_connections_per_address` connections (256 by default), and the same number over HTTP/3.
- An item too big for one SSE event (64 KiB) makes `emit` raise `ValueError`
  while an SSE listener is attached. Nothing is delivered to anyone, so
  NDJSON listeners do not get it either. Send smaller items, or detach the SSE
  listeners. With only NDJSON listeners, the item is sent whole.
- When the app shuts down, every stream listener ends after the items it holds,
  without `close()`. The flow is still open: a new app can attach listeners to it.

## Several workers

These flows are in memory, in one process. They do not reach another worker.
For that, use the events in [background](background.md).

## Tenants

A `SharedFlow` has no tenant. Keep one flow per tenant, in a dict with a
limit, and remove it when its last listener has gone:

```python run
from vector2 import SharedFlow

flows: dict[str, SharedFlow] = {}

def tenant_flow(tenant: str) -> SharedFlow:
    if tenant not in flows:
        flows[tenant] = SharedFlow(buffer=64, max_listeners=100)
    return flows[tenant]

assert tenant_flow("a") is tenant_flow("a")
assert tenant_flow("a") is not tenant_flow("b")
```

Remove the entry when `listeners` drops to 0 and nothing else uses it. A
listener of one tenant never sees another tenant's items, because they are
different objects.

## Tests

`tests/test_flow_shared.py` and `tests/test_flow_ops.py` cover each operator.
`tests/test_flow_docs.py` runs the examples on this page.
