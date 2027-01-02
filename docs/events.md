# Stored events

`Send[T]` and `Flow[T]` of [flow](flow.md) stay in one process. An event marked
`durable=True` is stored with your data by the module `events`, given to every
listener at least once, and read live across workers and machines.

```sh
vector2 install events
```

```toml
[modules]
use = ["postgres", "events"]
```

```python
@event(durable=True, key="order")
@dataclass
class Paid:
    order: int

@unit
class Orders:
    paid: Send[Paid]
    feed: Flow[Paid]

    @command
    async def pay(self, order: int) -> None:
        await self.paid(Paid(order))          # await it: an event that is not awaited is not stored

    @stream
    async def live(self, last: LastEventId) -> Flow[Paid]:
        return await self.feed.after(last.value)

@service
class Receipts:
    @listen(retries=5, deadline="1m", concurrency=4)
    async def send_receipt(self, paid: Paid) -> None: ...
```

Nobody calls `Receipts`, so the app names it: `App(Orders, provide=[Receipts])`, or the
`Feature` of its folder does. Without that the listener would never run, and the start
is refused.

## Sending

`await self.paid(...)` in a `@command` writes the event in the transaction of the
command: it is there when your data is, or not at all. Outside a transaction it
gets one of its own. A `@query` cannot send. An event belongs to the tenant of
the request; `shared=True` is for events of no tenant. Several workers need no
`local=True`. The class name is what is stored, so two durable events cannot have
one name, and a rename leaves the old events behind.

## Listening

`@listen` marks an `async def` method of a unit or a service with one parameter
of the event type (injected values are fine too).

- At least once: after a crash a listener may get an event twice.
  `event_id()` is the same over all tries and all listeners.
- Each listener has its own places, retries (`retries`, 0 to 20) and dead
  events. A slow or failing one does not hold up another.
- `concurrency` counts in each worker process, not over all of them.
- It runs as the tenant of the event, as a command with its own transaction,
  **with no user and no permissions**. There is no `allow=`: check in your code
  what a listener may do.
- Order: none. With `key=`, equal keys of one tenant reach one listener one after
  the other. A dead event frees its key; `retry` of it may run after later ones.
- Events that send events: at most 16 in a chain.
- A new listener gets events only from when all processes run its code. A renamed
  one keeps its waiting events with `aliases=("Receipts.old",)`.
- What waits for a listener or a broker that was taken out stays in the table,
  but no longer counts against `max_waiting` of its tenant.

## Live readers

`async for event in self.feed` and `return self.feed` in a `@stream` give the
events of the tenant from now on. Each server-sent event has an `id:`, which
`LastEventId` gives back when the browser connects again (an `after=` query
parameter of your own works too).
`await self.feed.after(id)` first gives what came after that event, in pages of
1,000: the stream ends after a full page, and a browser connects again with the
last id. When the id is older than `[events] keep`, or is not an event of this
type and tenant, the answer is a conflict: events are missing. Read the data
again and follow from now.

A reader that falls behind is never skipped in silence: a stream is cut (the
client connects again with its last id), and `async for` raises. In Python,
`reader = aiter(self.feed)` has `reader.last_id` for `after(...)`.

## A type that changes

A new field with a default is fine. An event that no longer fits (a field was
removed or changed) goes to dead at once for listeners, with the reason, and the
others go on. A reader in Python skips it; a client of a stream gets the stored
JSON as it is.

## Settings

```toml
[events]
database = ""       # an entry of [db]
workers = 16        # listeners at once in one process; 0 runs none here
poll = "1s"         # the longest pause between two looks
lease = "60s"
retry_base = "1s"
retry_max = "5m"
keep = "1d"         # how long a reader can go on after an id
keep_dead = "30d"
max_waiting = 10000 # unfinished events and deliveries of one tenant
max_forward = 100000 # deliveries of one tenant that wait for brokers
forward = []        # brokers that take every event, such as "kafka/out"
source = "vector2"  # the CloudEvents source
```

The tables need `vector2 migrate`, as those of other modules.

## Commands

```sh
vector2 events list
vector2 events dead
vector2 events retry ID      # outside dev: add --confirm ID
vector2 events drop ID
```

No command shows the data of an event.

## For brokers

Private services for other modules: `events.publish/1`
`[type, data, key, tenant, transaction]`, `events.take/1` `[names, many]` and
`events.finish/1` `[id, token, "done" | "retry" | "wait" | "dead", class, text]`.
Every name in `forward` gets every event; `take` gives the CloudEvents 1.0 form
with it. "wait" says that the broker cannot be reached: it uses no try, and the
pause grows to `retry_max`. The [brokers](brokers.md) use these.

## Live data

A value that is computed again after each event: [state](state.md).
