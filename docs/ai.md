# AI: ask a model, and agents

The module `ai` asks a language model. `@agent` (module `agents`) lets a model
use the routes you name, with the rights of the user who asks.

```toml
[server]
http_tcp = true
[modules]
use = ["db", "sqlite", "ai", "agents"]
[db]
kind = "sqlite"
name = "shop.db"
[ai]
provider = "openai"
model = "my-model"
base_url = "http://127.0.0.1:9000/v1"   # a model server on this computer
```

```python
from dataclasses import dataclass

from vector2 import App, Caller, Inject, command, query, unit
from vector2.agents import Agent, Agents, agent
from vector2.ai import AI, Message


@dataclass
class Order:
    id: int
    state: str


@unit
class Orders:
    @query(allow="orders")
    def get(self, order: int) -> Order:
        """One order of the shop, by its number."""
        return Order(order, "open")

    @command(allow="orders")
    def cancel(self, order: int) -> Order:
        """Cancels an order."""
        return Order(order, "cancelled")


@unit
class Help:
    @agent("Help the customer with their orders.", tools=["Orders.get", "Orders.cancel"])
    async def ask(self, question: str) -> Agent:
        """Answers and acts for the signed-in customer."""

    @command
    async def approve(self, run: str, approval: str, agents: Inject[Agents]) -> Agent:
        return await agents.approve(run, approval)

    @command
    async def shorten(self, text: str, ai: Inject[AI]) -> str:
        answer = await ai.ask("", [Message("user", "Say this in one line: " + text)])
        return answer.text


app = App(Orders, Help, tokens={"ann-token": Caller("shop", "ann", ("orders",))})
```

Run `vector2 migrate` once, then `vector2 dev` (`tokens=` works in `dev` only).

`POST /help/ask` with `{"question": "Cancel order 7"}`: `cancel` changes data,
so the answer has `"state":"waiting"` and the `approval` for exactly these
arguments. `POST /help/approve?run=...&approval=...` then runs the call.
A question is 1 to 16384 bytes of text; a longer one gets 422.

`AI` asks a model directly: `ai.ask(profile, messages)` gives an `Answer`, with
`answer=SomeDataclass` that class; also `stream` and `embed`. `profile` is `""`
for `[ai]`, else the name of `[ai.NAME]`. A proposed tool call runs nothing.

`temperature=` is 0 to 2 for `openai` and `gemini`. A call to `anthropic` with a
`temperature` gets 422 and nothing is sent: its API no longer takes one.
`answer=` works with all three providers. `cache=True` on a system message asks
`anthropic` to keep it; one request holds at most four such marks.

## Settings of `[ai]` and `[ai.NAME]`
| Key | Default | Limit and meaning |
| --- | --- | --- |
| `provider`, `model` | required | `openai`, `anthropic` or `gemini`; the name of the model |
| `api_key` | secret `ai.api_key` | not needed with your own `base_url` |
| `base_url` | the provider | `openai` only; HTTPS, or HTTP to this computer |
| `max_input`, `max_output` | 8192, 512 | to 262144 and 16384; a byte counts as a token; also cuts `@agent` |
| `timeout`, `retries` | `"20s"`, 1 | at most `"60s"`; 0 to 3, only when the provider did nothing |
| `requests_per_minute`, `parallel` | 60, 4 | 1 to 10000, 1 to 1024 |
| `tokens` | 32768 | in one minute; at least `max_input + max_output` |
| `input_price`, `output_price` | 0 | millionths of your money unit for a token |
| `cached_input_price`, `cache_write_price` | `input_price` | the same unit |
| `daily_cost`, `monthly_cost` | 1000000, 10000000 | the same unit; count nothing while prices are 0 |
| `embedding_model`, `embedding_provider` | none, `openai` | needed for `embed`; `openai` or `gemini` |
| `embedding_base_url`, `embedding_api_key`, `embedding_max_input`, `embedding_price` | none, none, 8192, 0 | key: secret `ai.embedding_api_key` |
| `redact`, `redact_key` | off | `["email", "phone"]` hidden from the provider; needs the secret `ai.redact_key`, 32 characters |

`vector2 secrets set ai.api_key --flavor release` stores a key. Limits are per
tenant and per user, in each worker. Requests, tokens and `parallel` count for each
profile; `daily_cost` and `monthly_cost` look at what all profiles spent together. A call first reserves `max_input +
max_output`, so with the defaults three calls at once fit, not four.
When a provider's answer names no usage, the call counts as the estimate of its
input (a byte as a token) plus `max_output`, also for cost.

## `@agent` and `[agents]`
| `@agent(instruct, ...)` | Default | Limit and meaning |
| --- | --- | --- |
| `tools`, `ask`, `auto` | none | `"Class.method"`, `"rag:source"` ([rag.md](rag.md)), at most 32; `ask`: a yes also for a read; `auto`: a command without one |
| `profile`, `max_rounds` | `""`, 6 | which `[ai.NAME]`; 1 to 16 |
| `seconds`, `max_tokens` | 25, 50000 | 1 to 600 and at most `[limits] request_deadline`; 1000 to 10000000 |
| `max_output` | 1024 | 1 to 32000, of one model call |

| `[agents]` | Default | Limit and meaning |
| --- | --- | --- |
| `database`, `approve` | `[db]`, none | where runs are stored; permission to approve runs of others in the tenant |
| `approval_minutes`, `keep` | 10, `"30d"` | 1 to 1440; `"1h"` to `"3650d"` after the last change |
| `user_tokens`, `tenant_tokens` | 200000, 2000000 | tokens in a day (UTC) |
| `user_calls`, `max_result` | 500, 8192 | model calls in a day (a tenant: ten times); 256 to 32768 bytes of a tool result |

When the results of the tools are larger than what is left of `max_input`, the
model gets them shorter, the older ones first, each with a mark such as
`[cut: 5120 of 8192 bytes left out]`. The stored run keeps them whole.

Without a database a command must be in `auto` and `seconds` at most 60. See
[memory](agent-memory.md) (by meaning it needs `embedding_model`),
[sandbox](sandbox.md), [evals](evals.md),
[tools of other servers](mcp_client.md), [A2A](a2a.md) and [mcp.md](mcp.md),
which offers your routes to other agents.

## Who may call
An agent route needs a signed-in user with a tenant; `allow=` adds a permission.
The model is offered only the tools the user may use, and each call is checked.
A run belongs to one user of one tenant. An API key cannot approve.

## Faults
A direct call of `AI` raises:

| Status | `code` | When |
| --- | --- | --- |
| 422, 404 | `E_VALIDATION`, `E_NOT_FOUND` | input over `max_input`, a wrong option; no such profile |
| 429 | `E_RATE_LIMIT` | a limit or a cost limit is reached |
| 503 | `E_UNAVAILABLE` | the provider fails or refuses; five failures close it for 30 s |
| 504 | `E_DEADLINE` | no answer within `timeout` |

With `answer=`, an answer of the wrong shape raises `ValueError` (a 500). An
agent answers none of these: the run has `"state":"failed"` and `text` says why.
Its routes answer 409 for a used or ended approval, 404 for a run not yours.

## See what an agent does
With `[pulse] enabled = true`, Vector Studio has a tab **Agents**: each run, its
state, its steps in order (model call, tool call, guard, approval), their times,
tokens, the limit or the error code that ended it. `vector2 pulse --agents`
(`--json`) prints the same; `pulse` must be in `[modules] use` for that. The
newest 50 runs of 200 steps each are kept, in `.vector/pulse/agents/`.
Tokens are shown, not money: the answer of a model call carries no price.

No question, answer or argument is written. To see them on your computer, set
this; they are cut to 500 bytes and what looks like a secret is hidden, which
cannot find every secret. Only `dev` may have it:

```ini
[flavors.dev.pulse]
agent_texts = true
```

## Test it without a provider
Point `base_url` at an HTTP server of your test that answers `/chat/completions`.
Serve with `app.serve(port=0)` and `tokens=`: a caller of `vector2.testing` is a
limited login and cannot approve.

## Limits
- `[ai]` limits start at zero again when a worker restarts.
- With prices set, one worker keeps what 917,504 tenants and users spent in a month. When
  more come, a new one gets 503 `E_UNAVAILABLE` until the month ends, and the log says so
  once. Without prices this list stays empty. At most 65,536 tenants and
  users can call in one minute.
- `@agent` takes no `rate=` or `guards=`; `guards=` of the unit count.
- A stream gives text only, no tool calls and no usage.
