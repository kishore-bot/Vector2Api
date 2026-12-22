# 11. VS Code extension

**Status: New, after Linux.** VS Code comes first. Other editors (JetBrains, Neovim) only later, if people ask.

## The idea

One extension, "Vector2API for VS Code". It finds a Vector2API project, runs and debugs it, shows every API and lets the developer call it, without Postman, Swagger UI or a second tool.

The extension holds no framework logic. It asks the `vector` CLI for everything, so the extension and the framework can't disagree.

## Features

| Feature | Does | Uses (built) |
| --- | --- | --- |
| **Detect** | Finds `vector.toml` and turns on. Shows the flavor (`dev`, `uat`, `release`) in the status bar | P15 |
| **Run** | Start, stop and restart `vector dev` with hot reload, in a VS Code terminal | `vector dev` (P14) |
| **Debug** | Breakpoints in units, jobs and listeners. One click: "Debug app" makes a `launch.json` for debugpy | P14 |
| **API explorer** | Vector Studio, see below: features, then units, then operations, with route, method, permission and transports | `vector explain` (P07), exports (P39) |
| **Call an API** | Pick an operation, fill a form made from its types, send it. Token from the `dev` flavor. Answer, status and time shown | `vector call` (P07) |
| **Go to code** | From an API in the panel to its method, and back. CodeLens above each operation: "Call", "Explain", "Copy curl" | `vector explain` |
| **Explain** | Hover on `@command` shows the control map for that operation: transaction, cache, events, permission, tenant filter | [01](01-principles.md) |
| **Pulse view** | Live requests, slow queries and errors of the running app, click to open the trace | Pulse (P31), dashboard (P33) |
| **Profiler** | Start a profile, see the hot functions in the editor | `vector profile` (P32) |
| **Database** | Migration status, generate and review a migration, explain a query | `vector db` (P21, P23) |
| **Jobs and events** | Waiting, running and dead jobs. Retry a dead job | `vector jobs` (P35) |
| **Tests** | Vector2API tests in the VS Code Test view, with the test database | `vector test` (P34) |
| **Generators** | Right-click a folder: new feature, unit, model, job | `vector g` (P13) |
| **Problems** | Startup errors, border breaks, Guard and security findings as editor warnings with a quick fix | `vector check`, Guard, `vector security` |
| **Secrets** | Add or change a secret through a hidden input box. The value is never shown | Secrets (P16) |
| **Export** | One click: OpenAPI, Postman or Bruno file | `vector export` (P39) |

## Vector Studio: our own API screen, instead of Swagger UI

Swagger UI is a long flat list of routes. Postman is a separate app that doesn't know your code. **Vector Studio** knows the whole app: its features, permissions, tenants, database, events and traces. It is one screen, used in two places:

- **in VS Code**, as a panel of the extension
- **in the browser**, at `/studio` on the dev server (on in `dev`, off in `uat` and `release` unless turned on)

The OpenAPI, Postman and Bruno exports (Built, P39) stay for teams that need them.

### Layout

```text
┌───────────────────┬────────────────────────────────────┬──────────────────────────────┐
│ 🔍 Search  ⌘K     │ POST /orders/place      ● HTTP/3 ▾ │ 201 Created   12.4 ms        │
│                   │ Orders.place  allow orders:create  │                              │
│ ▾ orders          │────────────────────────────────────│ Body │ Timing │ SQL │ Events │
│   ● recent   GET  │ Call as:  👤 ana · tenant farm-1 ▾ │                              │
│   ● place   POST  │                                    │ ▸ id      481                │
│   ● changes  SSE  │ item   [ seeds          ] ✓        │ ▸ item    "seeds"            │
│ ▸ payments        │ qty    [ 120            ] ✗ 1..99  │ ▸ qty     12                 │
│ ▸ advice  (AI)    │                                    │                              │
│                   │ [ Send  ⌘↵ ]  Copy as ▾  Save ▾    │ Timing  ▇▇▇▇▇▇ db 7.1 ms     │
│ ★ Saved           │                                    │         ▇▇ python 3.0 ms     │
│ 🕘 History        │ Contract │ Errors │ MCP view       │ Events  OrderPlaced → 2 jobs │
└───────────────────┴────────────────────────────────────┴──────────────────────────────┘
```

Three panes: **find** on the left, **build the request** in the middle, **understand the answer** on the right.

### What makes it better than Swagger UI and Postman

| Feature | Swagger UI | Postman | Vector Studio |
| --- | --- | --- | --- |
| Structure | Flat list by tag | Your own folders | Feature, unit, operation, as in the code |
| Form | Raw JSON box | Raw JSON box | Typed fields from the types. Rules (`Range`, `MaxLen`) checked while you type. Example values filled in |
| Login | Paste a token | Paste a token | **"Call as"**: pick a user, tenant and role from the dev flavor. Check a permission in one click |
| Transports | HTTP only | HTTP, some gRPC | Same call over HTTP/3, HTTP/2, gRPC, GraphQL or MCP |
| Answer | Body and headers | Body, headers, time | Plus a **timing bar** (database, Python, cache), the **SQL** that ran, **events** published, **jobs** queued, the Pulse **trace** |
| Live streams | No | Partly | `@stream`, SSE, WebSocket, WebTransport shown live |
| Code link | No | No | Jump to the method. CodeLens "Call" above each operation |
| Saved requests | No | In the cloud or an export | Plain files in `.vector/requests/`, kept in Git and reviewed like code |
| Chains | No | Scripts | **Scenarios**: call A, use a value from its answer in B, check the result. No scripting |
| Changes | No | No | **API diff**: what changed since the last commit, breaking changes in red |
| Errors | Status code | Status code | Every error code of the operation, with its meaning and a sample |
| AI | No | Separate | **MCP view**: how an agent sees this tool. "Explain this error" with the trace |
| Speed | No | Separate runner | Send 1,000 calls and see p50, p95 and errors |

### Design rules

- **Keyboard first:** `Ctrl+K` search for any operation, `Ctrl+Enter` send, `Alt+↑/↓` history.
- **Follows the VS Code theme**, light or dark. Clean type, enough space, no clutter.
- **Fast:** opens in under one second with 1,000 operations.
- **Safe:** secret values are never shown. Calls in `release` need a confirm step. Studio is off in `release` unless turned on, and then only for admins.
- **One code base:** the same web component in VS Code and in the browser, built with TypeScript.
- **Works offline:** no account, no cloud, nothing leaves the machine.

## What the CLI needs first (small framework work)

The extension needs stable, machine-readable output:

1. `vector explain --json`: units, operations, routes, permissions, transports, source file and line.
2. `vector call --json`: status, headers, body and time.
3. `vector check --json`: problems with file, line, code and a fix hint.
4. A local, authenticated Pulse stream for the dev server (the dashboard already reads it).

Each JSON format gets a version number, so an old extension works with a new framework.

## Rules

- Works only with the project's own `.venv` and `vector` CLI. Installs nothing silently.
- Never shows secret values. Never sends code or data outside the machine.
- `release` flavor actions (migrations, calls) need a confirm dialog.
- Built with TypeScript and the official VS Code API. Published on the VS Code Marketplace and Open VSX, together with the PyPI release.
