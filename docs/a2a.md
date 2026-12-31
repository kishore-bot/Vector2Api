# a2a: talk to other agents

The module `a2a` speaks the Agent2Agent protocol, version 1.0 (specification
v1.0.1), over JSON-RPC. It offers named agents and routes of your app to other
agents, and it asks other agents for you.

```
vector2 install a2a
```

## Offer your agents

```toml
[a2a]
url = "https://api.example.com/a2a"   # how others reach /a2a
name = "Shop"
description = "Answers questions about orders."
agents = ["Help.ask"]                 # @agent methods, needs the module agents
routes = ["Orders.get"]               # routes that only read
writes = ["Orders.cancel"]            # routes that change something
# version = "1"                       # of your agent, shown on the card
# permission = "a2a"                  # who may use /a2a at all
# running = 4                         # calls at once for one user; those to other agents are counted apart
# streams = 4                         # open streams for one user
# follow = 300                        # seconds a SubscribeToTask stream lasts
# resume = false                      # true: a message with a taskId takes the task on
```

Nothing that is not named here can be called. A name that fits no route stops the
start. Never name a route that approves a step of an agent in `writes`: another
agent could then call it with the token of your user.

`GET /.well-known/agent-card.json` is public. It shows `name`, `description`, the
names and docstrings of what you named, and that a bearer token is needed. It
never shows instructions, tools, models, permissions or other routes. A docstring
of a named method is public text.

## Who may enter

`POST /a2a` needs a signed-in caller: the same token as your other routes. Each
new task or route call runs the route as that caller, so `allow=`, `guards=` and
`rate=` count as for any request. Every request sends the header
`A2A-Version: 1.0`.

`resume = true` lets a message with a `taskId` take a task on. That checks
`permission` and `allow=`, but not the `guards=` and `rate=` of the route, so it is
off at first. Leave it off for an agent whose route has guards.

## Messages

- One agent named: a text part is the question.
- Several agents: add one data part `{"operation": "Help.ask"}`.
- A route: one data part `{"operation": "Orders.get", "arguments": {...}}`. The
  answer is a message with one data part, not a task.
- File parts (`raw`, `url`) are refused.
- A message that is sent twice runs twice: `messageId` is not compared. Name in
  `writes` only routes that can take that.

## Tasks

A task is one run of an agent. Its id is the id of the run, and its `contextId`
is the same. It belongs to one tenant and user. Everybody else gets "Task not
found", also somebody who may approve runs.

| Method | What it does here |
| --- | --- |
| `SendMessage` | Runs the agent and answers when it has ended or waits. |
| `SendStreamingMessage` | The same, with comments while it works, then the task. |
| `GetTask` | The task. No history. |
| `CancelTask` | Stops a task that has not ended. |
| `ListTasks` | Only tasks that have not ended. No times, no filter by time. |
| `SubscribeToTask` | The task, then its changes, looked up every second. |
| `SendMessage` with a `taskId` | With `resume = true`: goes on after an approval, or after its worker was lost. It never approves. |

A step that needs a yes gives `TASK_STATE_INPUT_REQUIRED`. Somebody with the right
to decide answers in your app (see `[agents] approve`). Then your app takes the run on,
or with `resume = true` the other agent does, with any message with the `taskId`.

## What is not offered

- Push notifications and the extended agent card.
- `returnImmediately`: a run cannot outlive its request.
- Your own `contextId` for a new task.
- The task id before the run has ended or waits.

A client that leaves a stream stops the run. With a database, such a task stays
`TASK_STATE_WORKING` until it is taken on (after the
lease of the run has ended) or `CancelTask` stops it. Without a database, approvals do not
work and a finished task is forgotten at once. Limits are counted in each worker.

## Ask another agent

```toml
[billing]
kind = "a2a"
url = "https://billing.example"   # the card is read below this address
permission = "billing"            # who may ask it
# token = "..."                   # a secret; needs tenant
# tenant = "acme"
# private = false                 # true: also private and loopback addresses
# timeout = 10                    # seconds, at most 30
# max_answer = 65536              # bytes
```

```python
from typing import Annotated

from vector2 import Named, command, unit
from vector2.a2a import Remote

@unit
class Help:
    billing: Annotated[Remote, Named("billing")]

    @command(allow="billing")
    async def invoice(self, question: str) -> str:
        answer = await self.billing.send(question)
        return answer.untrusted_text
```

With one remote agent in the settings, `billing: Remote` is enough.

The token goes only to the configured origin: a card that names another one is
refused, and redirects are not followed. What comes back is data of somebody else.
Give a model `quoted_text`, never `untrusted_text`, and check it before you act.
The client speaks A2A 1.0 only.
