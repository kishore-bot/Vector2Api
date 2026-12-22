# 08. AI, agents and memory

## What is built

| Feature | Status |
| --- | --- |
| MCP server over stdio and Streamable HTTP, with OAuth for the remote endpoint, tools, resources and prompts | Built (P27 to P30, P49) |
| MCP client with an HTTPS allowlist, timeouts and approved tools | Built (P49) |
| Guard: rules and approval for AI coding agents working on the project | Built (P27 to P30) |
| Model gateway with a token ledger, PostgreSQL quotas per tenant and user, spend limits | Built (P49) |
| Tool calls that need a reviewer's approval | Built (P49) |
| LangChain and LangGraph adapters | Built (P49, optional extra) |
| RAG with pgvector: versioned sources, citations, tenant isolation, found text treated as data | Built (P50) |

The gateway class is `vector2.ai.gateway.Llm` (renamed from `Model` in December 2026, so it no longer clashes with the ORM `Model`).

## AI by type

AI is a field like any other dependency:

```python
@unit
class Advice:
    ai: Llm            # the model gateway with token limits
    docs: Library      # RAG search, only this tenant's documents
    memory: Memory     # New: what the agent remembers about this user

    @query(allow="advice:ask")
    async def ask(self, question: str) -> Answer:
        found = await self.docs.search(question, limit=5)
        past = await self.memory.recall(question, limit=3)
        return await self.ai.answer(question, sources=found, context=past)
```

`Llm` is built. `Library` and `Memory` are working names.

## Agent memory in three layers (After Linux)

| Layer | Holds | How long | Built on |
| --- | --- | --- | --- |
| **Short-term** | The current conversation and agent state | One thread | LangGraph checkpoints stored in PostgreSQL, one thread per user |
| **Long-term** | Facts and preferences about a user | Until deleted | A memory table with pgvector, per tenant and user |
| **Shared knowledge** | Documents of the organization | Until replaced | P50 RAG |

Memory rules:

- Memory belongs to one user in one tenant. Row-level security, as in P50.
- The user can see and delete their memory (`vector` gives an operation for it). Required for privacy laws.
- What is stored is data, never instructions. A memory can't give tool access.
- Memory entries have an end date by default.
- No secrets and no private values (passwords, keys) are stored. A check refuses them.

## MCP improvements (After Linux)

| Feature | Does |
| --- | --- |
| Elicitation | A tool can ask the user a question in the middle of a call |
| Sampling | A server can ask the client's model, within the client's limits |
| Tasks | Long tool calls run as P35 jobs, and the client checks the status |
| Per-tool approval rules | `@command(approve="manager")` makes the MCP call wait for a human |
| Tool usage limits | Per tool and per caller, from the token ledger |
| `mcp=False` | Hide one operation from MCP |
| MCP registry entry | `vector mcp publish` writes a server card for registries |

## Agents (After Linux)

| Feature | Does |
| --- | --- |
| `@agent` | A LangGraph graph as a unit operation, with the same permissions, deadline and Pulse records |
| Human in the loop | A paused graph waits as a job. A reviewer approves or rejects through an operation or MCP |
| Agent evals | `vector test --evals`: fixed questions, expected tool calls, scores. Runs with a fake model in CI |
| Sandbox | Code that an agent writes runs in an isolated process with no network and a time limit |
| Tracing | Each step of an agent is a Pulse record: model, tokens, tools, time |

## External coding agent (After Linux)

Lets outside AI coding tools (Claude Code, Codex, Copilot and others) work on a Vector2API project safely.

| Part | Does |
| --- | --- |
| Project MCP server | `vector mcp project` gives the agent the project map, units, contracts, routes and tests. Read-only by default |
| Guard and constitution | The project's rules: allowed folders, forbidden actions, approvals (Built, P27 to P30) |
| Safe changes | The agent proposes changes through `vector g` commands, so files land in the right place |
| Check before accept | `vector check` (tests, lint, security, borders) must pass before a change counts as done |
| Audit | Every agent action is recorded: what, when, which tool, approved by whom |

## Safety rules for all AI features

- Tests never call a real model. Fakes only.
- Retrieved text, memory and tool results are data. They can't change permissions, tenant or tools.
- Every model call goes through the gateway: tokens counted, quotas checked.
- Keys for model providers come from the secret backend.
