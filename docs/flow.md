# Send and Flow

A unit sends typed events with `Send[T]`, and another one reads them with
`Flow[T]`. Nothing is wired by hand: the type says who sends and who reads.

```python
from dataclasses import dataclass

from vector2 import App, Caller, Flow, Send, command, event, stream, unit


@event(keep=0)
@dataclass
class OrderPlaced:
    order: int


@unit
class Orders:
    placed: Send[OrderPlaced]

    @command
    async def place(self, order: int) -> int:
        await self.placed(OrderPlaced(order))
        return order


@unit
class Board:
    placed: Flow[OrderPlaced]

    @stream
    def live(self) -> Flow[OrderPlaced]:
        return self.placed


app = App(Orders, Board, tokens={"dev-token": Caller("acme", "u1", ())})
```

`GET /board/live` gives one line of JSON for each order (server-sent events with
`accept: text/event-stream`). A `@stream` that returns a flow runs no Python for
each event, and the JSON is written once for all clients.

To work with the events, loop over them:

```python
async for placed in self.placed:
    ...
```

Leaving the loop closes the reader. For one event with a time limit:

```python
events = aiter(self.placed)
placed = await asyncio.wait_for(anext(events), 1)
```

A read that is cancelled loses nothing.

## Operators

A flow can be made from others. The result is a `Flow` again: loop over it, or
return it from a `@stream`.

```python
@stream
def big(self) -> Flow[Alert]:
    return self.placed.filter(lambda one: one.total > 100).map(to_alert)
```

| | Gives |
| --- | --- |
| `flow.map(function)` | each item as `function(item)` |
| `flow.filter(function)` | the items for which `function(item)` is true |
| `flow.debounce(0.3)` | an item only after 0.3 seconds without a newer one |
| `merge(a, b)` | the items of all, as they come |
| `combine(a, b, function)` | `function(newest of a, newest of b)`, each time one is new; the first time when each has one |

`merge` and `combine` come from `vector2` and take 2 to 32 flows.

- The functions are plain: `def` or `lambda`. To await for each item, write the loop.
- A flow is only a recipe: every loop and every client has readers of its own, for the
  tenant of its request.
- An error in a function ends the loop, or cuts the stream. The other sources close.
- `combine` takes only the newest: items that wait already are skipped.
- A flow with an operator runs Python for each item and each client. Without one, a
  `@stream` that returns a flow costs none. For many clients that see the same,
  send an event with the finished item.
- The method that returns it has to name the operator itself, so that the start can
  tell it from a flow of a wrong type.
- `session.follow` takes no flow with an operator: loop over it and `send`.

## @event

A `@dataclass`, checked like an answer. One event has 64 KiB of JSON at most.

- `keep=10`: a new reader first gets the last 10 events (1000 at most).
- `latest=True`: only the newest value; an equal one is not sent again.
- `shared=True`: one channel for everybody. Without it each tenant has its own.
- `local=True`: with several workers, each worker has its own events.
- `durable=True`: stored by the module `events`, for listeners and for readers
  across workers. See [events](events.md). `key=` goes with it.

## Tenants

The tenant of the request counts when an event is sent and when a reader is made.
A reader of one tenant never gets an event of another. Where there is no tenant
(a public route, a start hook, background work) `Send` and `Flow` raise an
error, unless the type is `shared=True`.

## Send and commit

In a `@command` (or a job) that a module or an `@around` wraps, events wait in
the engine and leave after the commit. An error, a cancellation or a failed
commit drops them all. One request holds 1,024 events at most. A `@command` of a
contract commits for itself, so its events leave when it ends. Everywhere else an
event leaves at once. A `@query` cannot send.

A task that a handler left behind keeps the tenant of its request. Do not start a
worker that lives for the whole app from a request: start it in `@on_start`.

## Limits

- Events stay in one process. With `workers` over 1 the app does not start,
  unless the type says `local=True` or `durable=True`.
- A reader that is too slow loses the oldest events. `reader.missed` says how
  many. A sender never waits.
- One type has 1,024 readers for each tenant, and 10,000 tenants at once. With
  `keep` or `latest` it is 1,000 tenants, each with 256 KiB of old events at most;
  the tenant that had no reader for the longest time loses them first.
- Between features, write the event in the `api.py` of the feature that sends it.
- When the app stops, readers get what they hold and then the end.
- A value that follows events: [state](state.md).
- `vector2 check` warns about a type that nothing sends or nothing reads.
- A `@query` of a contract may answer `Flow[T]`: the method returns a flow, the
  caller reads it with `async for` or passes it on in a `@stream`. It runs with
  the scope of a stream and ends with its caller. The items are not copied in
  the flavor `dev`.

## A flow of a module

`vector2._engine.module_flow(service, args, entry="")` opens a service of a
module that gives many texts, numbers or booleans. `async for` reads it, and a
`@stream` annotated `Flow[str]` (or `int`, `bool`) may return it, so no Python
runs for each item. The package of the module calls it, not your app.
`AI.stream` is one:
`async for piece in ai.stream("", messages)`, or return it from a `@stream`
annotated `Flow[str]`.

A refusal of the module before the first item is an ordinary error answer with
its status. After one second without an item the answer starts all the same, and
a failure then only cuts it off.
