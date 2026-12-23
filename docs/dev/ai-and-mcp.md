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
- `--approve-action` allows one matching action that `vector guard pre` asked about.

Tools the Guard knows (`_TOOLS` in `python/vector2/cli/guard.py`):

| Tool | What it does |
| --- | --- |
| `project_map` | Overview of the project |
| `explain`, `inspect_unit`, `explain_contract` | Wiring of a unit or contract |
| `check_architecture` | Border checks |
| `security_scan` | Static security scan |
| `inspect_config` | Config, with secrets hidden |
| `create_unit` | Make a unit. A change, so it is one of the effectful tools |
| `run_tests` | Run the project's tests. Effectful. Enable with `--allow-tests` |
| `check_database` | Database diagnostics. Effectful. Enable with `--allow-db-doctor` |
| `propose_change` | Stage a change for review. It is not applied. |

## 🛡️ Guard

`vector guard` shows and decides:

```sh
vector guard live        # bounded source checks of the project (for example, unit wiring)
vector guard preview     # print the digest of the current Guard rules, to review
vector guard activity    # print the recorded Guard events
vector guard task        # check and run trusted snapshot tests (--approve-action to approve once)
vector guard approve DIGEST   # accept the reviewed rules; needs an interactive terminal and APPROVE
vector guard pre TOOL --unit Orders --name recent   # check one tool request, print the decision
```

Each command prints machine-readable, value-free JSON results (`python/vector2/cli/guard.py`). Guard decisions are stored locally. The project's Guard settings are in `vector.guard.toml`.

## 📝 Proposed changes

An agent can **propose** a change. Only you can **apply** it.

```sh
vector agent propose change.json    # stage a reviewed change from a JSON file
vector agent list                   # proposals and their checks
vector agent apply <ID>             # type APPROVE at the terminal to apply
vector agent reject <ID>            # reject one pending proposal
```

A proposal is the full file contents, plus an optional unit to generate. It is staged in a private copy, checked by Guard, and stored with a digest. Apply works only from an interactive terminal, and only if the project still matches the snapshot the proposal was made against (`python/vector2/cli/agent_change.py`). Proposed tests are the agent's own code: they run at propose time only with `--allow-tests`, only when `vector.guard.toml` neither denies nor reviews `run_tests`, and only after the static checks pass. Paths in folders that the static checks skip (`build`, `dist`, `vendor`, `target`, `venv`, `node_modules`) are refused.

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

When Linux refuses the namespaces (some containers turn off unprivileged user namespaces), or on other systems, a run is refused with `Unavailable`. Pass `allow_weak=True` to run with the limits only; `Outcome.isolated` then is `False`.

> [!WARNING]
> The kernel is shared and there is no syscall filter. On a VM, including WSL, the code can still open vsock sockets to the host. For hostile code that may carry kernel exploits, add a VM.

## 🧭 Declared agents

`vector2.ai.agent_decl.agent(...)` declares a planner that may call only the operations you list:

- `tools=` lists the operations it may call. Each call goes through the same authentication, permission, Guard and approval checks as HTTP.
- `approve=` lists operations that need a human `review` first. Without a reviewer, the run stops with `ApprovalRequired`.
- `tools=` lists the operation names it may call. The budgets of `agent(...)` are `steps`, `tool_calls` (default 8), `tokens` and `deadline` (`python/vector2/ai/agent_decl.py`).
- `vector2.ai.run.run(steps=..., tools=..., tokens=..., deadline=...)` bounds the calls of a run. Its `tools` argument is the tool-call budget.

## 🌐 MCP over HTTP inside the app

`vector2.ai.mcp.MCPServer` is an opt-in MCP Streamable HTTP resource server that runs inside your app. Use it only when a remote MCP client must reach the app. For a local coding agent, use `vector mcp`.

## ✅ Checklist for an AI feature

- [ ] Every tool is a declared operation with an `allow=` permission.
- [ ] Only the operations you want are `--expose`d or `mcp=True`.
- [ ] Risky operations are in `approve=`.
- [ ] Model calls go through `AI`, so they are metered.
- [ ] Evals with a baseline run in CI.
