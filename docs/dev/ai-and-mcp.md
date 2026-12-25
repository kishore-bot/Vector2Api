# 🤖 AI and MCP

Vector2API is built for AI-written and AI-used code. Three parts work together:

1. **Typed operations.** Your routes are typed. An agent can see them as tools.
2. **Guard.** The operator decides what an agent may do: roles, access levels, checks and approvals.
3. **AI tools.** A metered model gateway, agent memory, evals and a sandbox for untrusted code.

```mermaid
flowchart LR
    Agent[Coding agent] -->|MCP stdio| Mcp[vector mcp]
    Mcp --> Guard{Guard: role, level, approval}
    Guard -->|allowed| Ops[Operations of your app]
    Agent -->|propose| Stage[Staged change]
    Stage -->|you type APPROVE| Apply[vector agent apply]
```

> [!WARNING]
> An agent never gets more than the operator grants. Expose only the operations you choose. The `mcp` option of a route is `True` by default, so review it.

## 🔌 Connect a coding agent

```sh
vector agent setup claude --dry-run          # show the changes, write nothing
vector agent setup claude                    # project MCP config, instructions and hooks
```

`setup` takes a client: `claude`, `codex` or `copilot`. It also takes:

| Flag | Values | Default |
| --- | --- | --- |
| `--role` | `coding`, `security`, `performance`, `release` | `coding` |
| `--level` | `read`, `execute`, `write` | `read` (execute with runner flags) |
| `--allow-tests` | flag | off. Lets the agent run this trusted project's tests. |
| `--allow-db-doctor` | flag | off. Lets the agent load the app for database diagnostics. |

Hooks check each tool request before it runs:

```sh
vector agent hook claude --pre
```

## 🧰 The local MCP server

`vector mcp` serves the project to a local MCP client over stdio.

```sh
vector mcp --app app.py --expose Orders.recent --expose Orders.one --role coding --level read
```

- `--expose UNIT.METHOD` (repeatable) adds one operation. Only exposed operations are visible.
- `--app` is the trusted local app that declares the operations.
- `--app-origin` and `--app-ca` point to a running app over HTTPS on loopback, if the tools must call it.
- `--approve-action` is refused. An action that needs review is approved only at a terminal, with `vector guard grant` (see [How an approval works](#how-an-approval-works)).
- App operations (`app.*`) that write go through the same Guard steps as `create_unit`: the policy, `review_tools`, the live checks and the audit. Read-only operations are checked by the policy and the audit only.

Tools the Guard knows (`_TOOLS` in `python/vector2/devtools/guard/guard.py`):

| Tool | What it does |
| --- | --- |
| `find_code` | What exists for a task, where new code belongs, and the decisions about it |
| `who_uses` | Who calls a class, method or function, and the routes, jobs and tests that depend on it |
| `decisions` | Why the code is as it is, and which decisions are out of date |
| `check_code` | `accepted` or `rejected`, with file, line and fix for each broken rule |
| `project_map` | Overview of the project |
| `explain`, `inspect_unit`, `explain_contract` | Wiring of a unit or contract |
| `check_architecture` | Border checks |
| `security_scan` | Static security scan |
| `inspect_config` | Config, with secrets hidden |
| `create_unit` | Make a unit. A change, so it is one of the effectful tools |
| `run_tests` | Run the project's tests in a sandbox. Effectful. Enable with `--allow-tests` |
| `check_database` | Database diagnostics. Effectful. Enable with `--allow-db-doctor` |
| `propose_change` | Stage a change for review. It is not applied. |

## 🧭 What the agent knows about your code

A coding agent often writes what is there already, or breaks a caller that it did not see. Four tools prevent that. They need no model and no index file: Vector reads the source again when it changed, and never imports it.

| When | Tool | The answer |
| --- | --- | --- |
| Before new code | `find_code("refund an order")` | Existing code with file and line, the feature it belongs to, the words nobody uses yet |
| Before a change | `who_uses("Orders.refund")` | Each caller with its lines, then routes, jobs and tests |
| Before both | `decisions()` | Reasons and lessons |
| After the change | `check_code()` | The rules that are broken, with file, line and fix |

`vector agent setup` writes these steps into the instructions of the agent. `possible` in an answer of `who_uses` means: a call of that name on a value whose class is not known. `complete: false` means that a file could not be read, so "nobody uses it" is not proven. Values, defaults and tokens are never in an answer.

### Decisions and lessons

```sh
vector decision add "Refunds are never deleted" --why "The accountant needs them." --about Orders.refund
vector decision add "Do not round before the sum" --kind lesson --why "Invoices were 1 cent off." --about Invoices.total
vector decision list           # `stale` names code that changed since; exit code 1 then
vector decision confirm 0001   # you read the new code and the decision is still right
```

A decision is a file in `docs/decisions/`, so it is reviewed and versioned with the code. An agent can only propose one, with `propose_change`. You apply it.

### Limit the files of a task

```sh
vector agent task start refunds --allow features/orders --allow tests   # type APPROVE
vector agent task show         # the task, and files that were changed outside of it
vector agent task end
```

While a task runs, the hook refuses an edit of another file, a proposal for another file is refused, and `check_code` and `vector guard live` report every other file that changed (`G109`), also when a shell command changed it.

> [!NOTE]
> The limit stops mistakes. It is no wall against a hostile program that runs as you: such a program can do what you can do.

## 🛡️ Guard

`vector guard` shows and decides:

```sh
vector guard live        # bounded source checks of the project (for example, unit wiring)
vector guard preview     # print the digest of the current Guard rules, to review
vector guard activity    # print the recorded Guard events
vector guard task        # check and run trusted snapshot tests (an ASK waits for `vector guard grant`)
vector guard approve DIGEST   # accept the reviewed rules; needs an interactive terminal and APPROVE
vector guard grant       # list the actions that wait for approval; needs an interactive terminal
vector guard grant DIGEST     # grant one of them once, for 10 minutes; needs an interactive terminal and APPROVE
vector guard pre TOOL --unit Orders --name recent   # check one tool request, print the decision
```

Each command prints machine-readable, value-free JSON results (`python/vector2/cli/guard.py`). Guard decisions are stored locally. The project's Guard settings are in `vector.guard.toml`.

### How an approval works

1. An action that `vector.guard.toml` puts in `review_tools` answers `ASK`. The answer has `action`, a name of this exact action: the tool, its arguments, the role and level, the rules and the project snapshot. Naming the action grants nothing.
2. You run `vector guard grant` at a terminal. It lists the waiting actions. `vector guard grant DIGEST` shows the one you choose and asks you to type `APPROVE`.
3. The grant lasts 10 minutes and is used once. The agent retries, and the action runs. Any change to the action or to the project gives a new name, so an old grant does not match it.

Approvals are stored in `.vector/guard/state.json` (private, owned by you, mode 0600), with the pending actions and the grants. The approvals and the applied changes have their own quota of 256 events. Refused calls are kept apart, in 128 events, so a flood of them cannot push out an approval.

What holds:

- No flag, hook or MCP call grants an action. `vector mcp` and `vector guard task` refuse `--approve-action`. `vector guard grant` refuses to run unless both stdin and stderr are a terminal, so a CI job or a pipe is refused.
- The hooks refuse the shell and file tools that name `guard grant`, `guard approve`, `--approve-action` or `.vector/guard`, including reads of that folder.
- The ASK answer, the hook messages, the MCP answers and `vector guard activity` never show a grant. Activity lists only the digest of an action that was granted and used.

What the guard cannot stop: an agent that runs as you with a free shell can do what you can do. It can read or write `.vector/guard/state.json`, run a script that does not name the blocked text, or open its own pseudo terminal. The hooks check the known tools and their command text only. Read the list that `vector guard grant` shows, and approve only an action that you asked for.

## 📝 Proposed changes

An agent can **propose** a change. Only you can **apply** it.

```sh
vector agent propose change.json    # stage a reviewed change from a JSON file
vector agent list                   # proposals and their checks
vector agent apply <ID>             # type APPROVE at the terminal to apply
vector agent reject <ID>            # reject one pending proposal
```

A proposal is the full file contents, plus an optional unit to generate. It is staged in a private copy, checked by Guard, and stored with a digest. Apply works only from an interactive terminal, and only if the project still matches the snapshot the proposal was made against (`python/vector2/devtools/guard/change.py`, asked from `python/vector2/cli/agent_change.py`). Proposed tests are the agent's own code: they run at propose time only with `--allow-tests`, only when `vector.guard.toml` neither denies nor reviews `run_tests`, and only after the static checks pass. They run on a copy, in the same Linux namespaces as [the sandbox](#-the-sandbox): no network except an own `localhost`, no files of your computer, and every process ends with the run. Python's packages are there, read-only. When Linux refuses user namespaces (some containers, and Ubuntu with its default AppArmor rule), the tests run without isolation and the message says so. Paths in folders that the static checks skip (`build`, `dist`, `vendor`, `target`, `venv`, `node_modules`) are refused.

## 💬 Model calls: the AI gateway

`vector2.ai.gateway.AI` makes model calls that are:

- **scoped** to the caller (tenant and user),
- **metered** in a durable ledger, with quotas per tenant and per user,
- **typed**: results come back as a `Reply`.

Providers implement the `Provider` protocol (`chat` and `embed`). Models are named with `Llm`. `vector2.ai.langchain` gives LangChain chat models and embeddings that use the gateway.

```sh
vector ai schema                    # print the ledger SQL to review
```

The ledger table is created by a migration you review. The SQL is in `python/vector2/ai/ledger_schema.sql`.

### Streaming text

`AI.stream(model, messages, key=...)` yields text as it arrives. It uses the same quota, deadline, output limit and settlement as `chat`. A fallback is used only if the first event fails. Structured output is never streamed: use `chat` with a type for a checked result.

```python
@stream(...)
async def answer(self, question: str):
    return Flow(lambda: ai.stream(model, [Message("user", question)], key=f"ask-{request_id}"))
```

Closing the stream closes the provider connection and settles the call as `uncertain`. `vector2.protocols.agui.text_events(chunks)` turns the same text into AG-UI `TEXT_MESSAGE_*` events. The events were checked against the `ag-ui-protocol` 1.0.0 types.

### Tool proposals and a planner for `@agent`

`AI.propose(model, messages, tools)` returns a `Turn`: text and a tuple of `ToolCall` values (`id`, `name`, `arguments` as JSON text). The model never runs anything. `ToolDef` names must be 1 to 64 letters, digits, `_` or `-`.

`model_planner(ai, model, Tools.schemas(), task=...)` turns proposals into `Step`s for an `Agent`. Undeclared names are refused, malformed or oversized arguments are refused, and tool results come back quoted as data. Only the first proposed call runs per turn.

```python
planner = model_planner(ai, model, tools.schemas(), task="List the two newest orders.")
declared = Agent(planner, name="orders", tools=["orders.list"])
result = await declared.run(invoke=lambda name, args: tools.call(name, args, token=token))
```

Limit: this gateway uses Chat Completions for OpenAI-compatible servers. OpenAI's current docs say some newer models need the Responses API for tool calling, so tool proposals may be refused on those models. Gemini tool schemas go through `parametersJsonSchema`.

### Self-hosted servers, concurrency and breakers

- `[ai] base_url` takes HTTPS. Plain `http://` is allowed only for `localhost` or a loopback IP, and any other host is refused at startup. A key is optional for a local server.
- `[ai] parallel` (default 4) limits model calls running at once for each user. The limit is held in the PostgreSQL ledger, so it holds across workers.
- Each worker keeps a circuit breaker per provider and model. It opens after five failures in a row, uses the fallback while open, and allows one trial call after 30 seconds. A refused quota or bad caller input is not a provider failure. The breakers live in memory, at most 256 pairs, so they reset on restart.
- `[ai] cached_input_price` and `cache_write_price` (optional, integer micro-units) price cache hits and cache writes. Unset, both bill at `input_price`.

Tests: `tests/test_ai_stream.py`, `tests/test_ai_tool_calls.py`, and the gateway tests for breaker, quota and `base_url`. Nothing here has been run against a live provider.

## 📚 Answers from documents: `@rag` and `@cag`

Use them when a route should answer from your own documents. Both are `POST` routes. They take the question in the body, check `allow=` like any route, and return `Answer`. The model instruction is `instruct=`. It never appears in OpenAPI, the docs or `vector explain`. The docstring is the public description.

```python
@unit
class Help:
    @rag("manuals", instruct="Answer briefly, only from the manuals.", top_k=5, allow="help:ask")
    async def ask(self, question: str) -> Answer:
        """Answers a question about our products."""

    @cag("company-rules", instruct="Explain the company rules.", allow="help:ask")
    async def rules(self, question: str) -> Answer:
        """Explains the company rules."""
```

The body must be empty (a docstring or `...`). The method must be exactly `(self, question: str) -> Answer` and `async def`; anything else stops the app at startup. Type hints are read with the framework's `hints()`, so string annotations work. The public body is only `question`.

`rag`, `cag` and `Answer` live in `vector2.ai.knowledge`, and that import is the one to use: `from vector2.ai.knowledge import rag, cag, Answer`. The top-level `rag` name is not exported, because it would hide the `vector2.rag` module. `Answer` and `cag` are exported from `vector2`. The decorators are typed: they return the same function type they received.

**RAG or CAG?**

- **RAG** (`@rag`) searches the source for the closest passages (`top_k`, `min_score`) and sends only those. Use it for large sources. Cost grows with the question, not with the size of the source.
- **CAG** (`@cag`) sends every passage of one small source, in a fixed order, on each call. Use it when the whole source fits the model's context limit. The provider caches the unchanged prefix, so repeat questions cost less. If the source is too large, the call is refused and you should use `@rag`.

**How big a @cag source may be.** `max_input` counts one token per UTF-8 byte, so a byte of text is one unit of the limit. With the default `max_input = 8192`, the passages of a `@cag` source may total about 7,000 bytes, less the instruction, the question and a fixed reserve of 256 bytes. Each passage also counts 64 bytes for its quote. To allow a bigger source, raise `max_input` (up to 262144) and raise `tokens` so it covers `max_input + max_output`; the app refuses to start otherwise. A source over the limit is refused before any passage is read.

**Settings.** `[ai]` in vector.toml holds `provider`, `model`, `max_input`, `max_output`, prices, `embedding_provider`, `embedding_model`, `embedding_dimensions`, `sources`, `timeout`, `retries` and the quotas. Keys are never in the file: `vector secrets set ai.api_key` and, for a separate embeddings key, `ai.embedding_api_key`. `base_url` and `embedding_base_url` point at an OpenAI-compatible server (HTTPS only). Wrong values stop the app when it starts. The settings are read only by apps that use AI.

**Loading documents.** A document is a list of text chunks, up to 128 chunks of 16 KiB and 1 MiB in total. Each document belongs to one configured source and has a version. Load it with `Rag.ingest(document, chunks, source=..., version=..., dated=..., media_type="text/plain")`. A version must be newer than the stored one. Embeddings for the chunks go through the gateway, in batches that fit the embedding limit.

**Costs and limits.**

- Every model and embedding call is metered in the ledger. Quota is reserved before the call and settled after it.
- Each call reserves `max_input` plus `max_output` tokens, so `tokens` must cover both.
- Unknown or failed calls are charged conservatively. A retry with the same key is refused, not charged again. Only safe errors are retried.
- A question longer than the context limit is refused before any call.
- A `@rag` answer with no passage above `min_score` makes no model call. It returns `found=False` with a fixed text.
- Citation numbers the model invents are removed from the text, and only real passages are returned as sources. If the model cites nothing, `sources` is empty; it is not filled with every passage.
- Documents are quoted as JSON data in a user message. Their text is never placed in the system instruction.
- Answers are not cached. A CAG source is cached in memory per worker, keyed by tenant, source and a digest of every document's name, version, date and size. The cache holds at most 4 MiB in total per worker, and the least recently used entries leave first. A `@cag` call reads only the document names, versions and sizes; it reads the chunk text only on a cache miss, in the same snapshot. Any new version changes the digest, so the next call sees it at once. `Rag` has no delete call, so a removed document is only seen as a changed source when a version is written.
- Idempotency: `@rag` and `@cag` are `fresh` routes that run outside a transaction, so no database transaction is held during the model call. With an `Idempotency-Key` header, the model call key is a hash of the tenant, the user, the operation, the header and the question; a repeat is refused by the ledger, not charged. Without the header, each call gets a fresh key, so a client retry is charged again. The code is in `core/plan.py` (`untransacted`) and `core/idempotency.py`. The stored-answer path in `data/tx.py` is not used for model calls.

**MCP.** `mcp=True` is the default, so an answer route is an MCP tool with the same `allow=` check. The MCP tool takes `body.question`. The instruction is not sent to MCP clients. Use `mcp=False` to hide a route from MCP.

**Prompt caching on the wire.** Anthropic gets one `cache_control` breakpoint after the documents. OpenAI caches the stable prefix automatically. Gemini uses its implicit cache on the stable prefix. Explicit Gemini caches (`cachedContents`) are not used.

## 🧠 Agent memory

`vector2.ai.memory.Memory` has three layers:

| Layer | Scope |
| --- | --- |
| Short-term | Thread keys, for one conversation |
| Long-term | One user's notes in one tenant |
| Shared RAG | Tenant-scoped retrieval |

Long-term memory is protected by PostgreSQL row-level security (`python/vector2/ai/memory_schema.sql`). Recalled text is quoted data. It never grants tools, roles or tenants.

```sh
vector rag schema       # the retrieval migration, fresh install
vector rag upgrade      # the v1 upgrade SQL
```

## 💰 Usage, cost and spend warnings

The ledger records each call's feature name, start and end time, outcome, cache-read and cache-write tokens, and cost. When a call names no `feature=`, the feature is the running operation's name (for example `ask`), cut to 128 bytes. Refusals by quota are counted per day. Costs are **estimates**: the tokens the provider reported, times the prices in `[ai]`. They are not an invoice.

A 0.2.0 database upgrades with `vector ai upgrade`, which prints only the v1 to v2 step. It is additive: old rows get feature `""`, and `settle` is replaced with `CREATE OR REPLACE`, so its grants stay. The file header lists every grant the app role needs (tables `refusals` and `alerts`; functions `admit`, `reserve` with 12 arguments, and `warn`). Workers on 0.2.0 keep working during a rolling upgrade, because the old 11-argument `reserve` still exists. A new install uses `vector ai schema`.

`vector2.ai.usage.usage_report` returns one tenant's rows by day, user, feature, provider and model. The window is at most 366 days and the report has at most 1000 rows. `AiUsage` is a ready unit you add yourself, with its own permission `ai-usage:read`:

```python
app = App(AiUsage, ...)          # GET /ai-usage/report, needs the permission ai-usage:read
```

```sh
vector ai usage --tenant acme --days 30 --app app.py   # operator view; --json for JSON
```

Set `[ai] budget_warning = 0.8` (share of the daily or monthly budget) and `spike_factor = 3.0` (the last 15 minutes against the average 15 minutes of the day before). 0 turns either off. Each warning is written once per window, as a log line with no personal data. Pass `on_alert=` to `settings.gateway(...)` to receive a typed `Alert`.

Warnings never delay or fail a model call. They run after the answer is settled, inside a 2-second bound, so a slow hook cannot turn a finished answer into a timeout. The spike scan runs at most once a minute per tenant in each worker, and is skipped for free calls. The budget check uses settled spend only, so reserved spend in flight is not counted yet.

## 🙈 Redaction in the gateway

Off by default. Turn it on with `[ai] redact = ["email", "phone"]`. It needs a placeholder key in the vault, at least 32 characters, or startup stops:

```sh
vector secrets set ai.redact_key --flavor dev   # then the same for each flavor you run
```

Pass literal strings the app knows with `literals=`, which is called once per request:

```python
gateway = settings.gateway(found, db, models, literals=lambda: current_customer_names())
```

Chat, stream, tool proposals and embeddings all redact the user and document text before it leaves the process. Placeholders such as `[EMAIL_3f9a0c1d2e4b5a6f]` come back in the reply, including across stream chunks. A placeholder is an HMAC-SHA256 of the tenant and the value, with `ai.redact_key` as the secret. The same document gives the same text on every call, so a provider's prefix cache keeps working. Two tenants never share a placeholder. The key is never derived from a provider key and is hidden from `repr`. Without a tenant (in tests only) placeholders are numbered, such as `[EMAIL_1]`. Text a user types as a placeholder is restored as typed.

Tool arguments are **never** restored. They reach app code and other systems, and an email written into JSON can break it. Your tool gets the placeholder and looks up the real value from its own data.

It does not detect names, addresses, account numbers or other free text. Phone numbers are matched by digit count, so some formats are missed and some long numbers are replaced. Rotating `ai.redact_key` changes every placeholder, so do it only between conversations. If the literal hook fails, the call is refused and nothing is sent.

## 🧵 Long chats

`vector2.ai.history.History` keeps a conversation inside a token budget. The newest messages stay whole. Older ones become one short summary, made by a cheaper model through the gateway (metered under feature `history.summary`).

```python
history = History(db, ai, summarizer=cheap_model, tokens=8192)
await history.append("support", [Message("user", text), Message("assistant", answer)])
fitted = await history.fit("support", system=[Message("system", "Be brief.")])
```

`fitted.messages` is what to send. System messages are never stored or summarised. The summary goes to the model as a user message, not a system message, and it is quoted JSON marked as data, not instructions. It is merged with the following user turn so roles keep alternating. A stored summary is reused until new messages overflow the budget, and it is replaced only if the message it covers still exists in that thread. A deleted and recreated thread never gets the old summary. If the summary call fails, `fitted.summary_failed` is true and only the newest messages are sent. `fitted.dropped` counts older messages that fit neither the window nor the summary. `fit` reads only the newest messages that fit the budget, so a long thread costs no more to read. `fit` refuses to run inside an open transaction, with a clear message, as `@rag` does. `delete(thread)` and `purge_expired()` remove stored text. Tables are per user and tenant, with row-level security forced (`history_schema.sql`). Parallel appends are ordered on the thread row and lose nothing.

## 🧪 Evals

Score an agent or tool against recorded cases, with no model call:

```sh
vector ai eval cases.json --threshold 0.9
vector ai eval cases.json --baseline saved-report.json --tolerance 0.02
```

A case file is JSON: `{"cases": [{"id", "prompt", "expect_tools", "forbid_tools", "expect_text", "recorded": {"text", "tools"}}]}`. A case passes when the expected tools were called, no forbidden tool was called, and the expected text appears. A drop below the baseline beyond `--tolerance` fails the run (`python/vector2/ai/evals.py`).

## 📦 The sandbox

`vector2.ai.sandbox.run_python(code, ...)` runs untrusted Python in a separate interpreter. It has:

- an empty environment, a fresh temporary folder, closed stdin,
- output caps in bytes, a wall-clock timeout, and CPU and memory limits,
- on Linux, its own user, mount, network, PID, IPC and UTS namespaces: no network, a private 64 MiB root that holds the scratch folder and shows only the system and Python folders (read-only), no host processes and no capabilities.

When Linux refuses the namespaces (Ubuntu 24.04 and some containers refuse them to a normal user), or on other systems, a run is refused with `Unavailable`. Pass `allow_weak=True` to run with the limits only; `Outcome.isolated` then is `False`.

> [!WARNING]
> The kernel is shared and there is no syscall filter. On a VM, including WSL, the code can still open vsock sockets to the host. For hostile code that may carry kernel exploits, add a VM.

## 🧭 Declared agents

`vector2.ai.agent_decl.agent(...)` declares a planner that may call only the operations you list:

- `tools=` lists the operations it may call. Each call goes through the same authentication, permission, Guard and approval checks as HTTP.
- `approve=` lists operations that need a human `review` first. `rules=` also requires review for calls outside a tool's `Only` constraints. Without a reviewer, the run stops with `ApprovalRequired`.
- `tools=` lists the operation names it may call. The budgets of `agent(...)` are `steps`, `tool_calls` (default 8), `tokens` and `deadline` (`python/vector2/ai/agent_decl.py`).
- `vector2.ai.run.run(steps=..., tools=..., tokens=..., deadline=...)` bounds the calls of a run. Its `tools` argument is the tool-call budget.

## 🌐 MCP over HTTP inside the app

`vector2.ai.mcp.MCPServer` is an opt-in MCP Streamable HTTP resource server that runs inside your app. Use it only when a remote MCP client must reach the app. For a local coding agent, use `vector mcp`.

## 🛑 Agent routes, approvals and the audit log

`@agent_route` makes an agent a route. The planner may call only the tools you list. Local tools run in process with the same checks as HTTP for the caller. Remote tools go through `Connections`.

```python
@unit
class Desk:
    @agent_route(
        tools=["orders.recent", "orders.note", "orders.refund"],
        approve=["orders.refund"],
        instruct=INSTRUCT,      # private: never in OpenAPI, MCP, explain, logs or errors
        allow="desk:run",
        fields=("query_order",),  # the only argument values written to the audit log
    )
    async def help(self, task: str) -> AgentAnswer:
        """Helps staff with orders. Refunds need a reviewer."""


AgentRuns = agent_units(Desk.help, approver="agent:approve", audit="agent:audit")
```

- The agent's name is its unit and method, such as `desk_help`. Two routes with one name are a startup error.
- A tool in `approve=` or a call that fails an `Only` rule pauses the run. It is stored in PostgreSQL and the answer status is `waiting`.
- `agent_units(..., name="AgentRuns", path="/agent-runs")` adds these routes: `GET /agent-runs/waiting`, `POST /agent-runs/{run}/approve`, `POST /agent-runs/{run}/reject`, `POST /agent-runs/{run}/continue`, and `GET /agent-runs/audit`. Give a second agent its own `name` and `path`. The reviewer routes are never MCP tools, and an agent cannot list them in `tools=`.
- An approver sees and decides only the calls of its own agent. Another agent's call is a 409, even for a user who holds both permissions.
- An approval is bound to the run, the step, the tool and the argument digest. It is used once and expires after one hour by default. Nobody approves their own run unless `self_approve=True`.
- `continue` checks the original user's current permissions again. Changes to the app's declaration, argument rules, or accepted connection pins require a new run.
- A segment has one deadline, and it covers the approved call too. The run's lease is the deadline plus 30 seconds.
- A call that may have run and has no result ends the run as `unknown`. This covers a crash, a timeout, and a cancel. A run whose lease expired while running ends `unknown` too, and it is never planned again.
- Every call writes an intent row before it runs, then an outcome row. If the intent row cannot be written, the tool does not run.
- A tool's own error message goes to the planner, so it can correct its arguments. Other exceptions show only "the tool failed".

Use `Only` from `vector2.ai.agent_route` with one rule per tool. For example, add
`rules=[Only("orders.refund", query_order=r"o-[0-9]+")]` to require review for other
order identifiers. Every named field must be present, be a string of at most 4,096
characters, and match the entire pattern. Use `**{"body.address": r".+@example\.com"}`
to check a field inside a JSON object. Patterns support literals, dots, character
classes and one optional quantifier (`*`, `+`, or `?`). Keep `approve=` for tools
that always require review. A one-use approval still requires the tool's usual
permissions, schema, and remote pin checks.

Audit and grants: the schema in `python/vector2/ai/agent_schema.sql` lists its exact grants. The application group `vector2_agent_app` can insert into `vector2_agent.audit` but cannot update or delete it. Only the maintenance group `vector2_agent_maintenance` can run `vector2_agent.purge_audit(...)`, which deletes a bounded number of old rows.

The tests that cover this are `tests/test_ai_agent_route.py`, `tests/test_ai_approvals.py` and `tests/test_ai_audit.py`.

Not covered yet:

- The tenant concurrency gate and the HTTP body limit do not apply to in-process tool calls.
- MCP calls are not in the audit log.
- The existing `@agent` is not connected to the audit log.
- A tool that writes but is not in `approve=` runs without a person. Startup logs a warning for each such tool, and the app still starts.
- A remote tool needs a `[connect]` section or a `Connections` instance. A provider function is not read at startup, so its remote tools are refused there.
- A process that crashes before a call is saved leaves a `proposed` row with no outcome. Nothing reads that row back yet.

## ✅ Checklist for an AI feature

- [ ] Every tool is a declared operation with an `allow=` permission.
- [ ] Only the operations you want are `--expose`d or `mcp=True`.
- [ ] Risky operations are in `approve=`.
- [ ] Model calls go through `AI`, so they are metered.
- [ ] Evals with a baseline run in CI.
