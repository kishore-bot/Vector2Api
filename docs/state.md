# Live data: @state

A `@state` method computes a value and keeps the readers of it up to date.

```python
from dataclasses import dataclass

from vector2 import App, Flow, Send, command, event, state, stream, unit


@event
@dataclass
class OrderPlaced:
    order: int


@unit
class Board:
    orders: Orders          # a repo
    placed: Send[OrderPlaced]

    @state(on=OrderPlaced)
    async def open_orders(self, region: str) -> Summary:
        return await self.orders.open_in(region)

    @stream
    def live(self, region: str) -> Flow[Summary]:
        return self.open_orders.flow(region)
```

- Called, `await self.open_orders(region)` computes once, as without `@state`.
  Nothing is cached, so a `@query` never gives an old value.
- `.flow(region)` gives the value now, and a new one after each event of `on`
  (one event type or a tuple). A `@stream` returns it, or `async for` reads it.
- All readers of one key share one computation. The key is the method, the
  tenant, the user and the arguments. `shared=True`: all users of a tenant
  share it, for an answer that does not depend on the user. The tenant is always
  in the key.
- Events that come while it computes give one more run afterwards. `at_most`
  (default 0.05) is the least number of seconds between two runs.
- A value with the same JSON as the last one is not sent again. One value has
  1 MiB of JSON at most.
- A run reads only, as a `@query` does, for the tenant (and the user) of the
  first reader, with no permission at all. Permissions are checked by the route
  of each reader. So a module that asks for a permission refuses it: pass what
  the method needs as arguments. A run has `[limits] request_deadline`.
- The computation starts with the first reader of a key and ends with the last,
  also in the middle of a run or of the `at_most` pause. A stop of the app ends
  all of them.
- An error ends the flow of all readers of the key: `async for` raises it, a
  stream to a client is cut (also when the first run fails: the client gets a
  200 and a cut body). The next `.flow()` starts again.
- `on` takes events of the process and durable ones. With several workers a
  durable type works over all of them; another one needs `local=True`, as with
  [flow](flow.md).

A state method is a plain `async def` of a unit, a service or a repo: not a
route, not a `@db` function, not on an object made for each request. Its
parameters are values that can travel. It takes no `Caller` and no `Inject`.

```toml
[limits]
max_states = 1024      # keys at once in one worker
state_readers = 256    # readers of one key
```

Over either limit `.flow()` answers 503.
