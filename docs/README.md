<p align="center"><img src="assets/hero.svg" alt="Vector2API 2.0" width="100%"></p>

# Vector2API guides

One page for each feature. New here? Read [start.md](start.md), then [handlers.md](handlers.md) and [database.md](database.md).

## Start here

- [start.md](start.md): install, a first app, the commands and flavors.
- [architecture.md](architecture.md): how the engine, the modules and one request work, for readers of the code.
- [handlers.md](handlers.md): units, queries, commands, streams, paths, errors.
- [threads.md](threads.md): `@on(blocking)` and `@on(cpu)`, slow plain code beside the requests.
- [answers.md](answers.md): what a route answers: success, only the promised fields, errors, a wrapper.
- [forms.md](forms.md): forms and files that come in.
- [raw.md](raw.md): `@raw`, the request as it came and bytes out.
- [files_out.md](files_out.md): answers that are not JSON: HTML, text, bytes, files, redirects, headers and cookies.
- [types.md](types.md): typed bodies and answers, field rules, wrong bodies.
- [errors.md](errors.md): all error codes, 400 against 422, `fields`.
- [database.md](database.md): models, `@db`, migrations, bytes and encrypted fields.
- [queries.md](queries.md): lists, filters, pages, search, changes, versions and soft delete, with one app.
- [cache.md](cache.md): one `@cached` cache for all workers and machines (Redis, Valkey).
- [injection.md](injection.md): providers, scopes, cleanup, start and stop, tests.
- [settings.md](settings.md): `vector.toml` sections, your own settings, secrets, workers, certificates.
- [logs.md](logs.md): the id of a request in every log line, text or JSON.
- [modules.md](modules.md): add and remove features.
- [native-extensions.md](native-extensions.md): write a module in C or C++.

## Web

- [sessions_live.md](sessions_live.md): `@session`, live talk with a client over a WebSocket.
- [share.md](share.md): `@query(share=True)`.
- [together.md](together.md): several reads at the same time.
- [rates.md](rates.md): how often a caller may ask. [cors.md](cors.md): a website on another address. [compression.md](compression.md): smaller answers.
- [static.md](static.md), [uploads.md](uploads.md), [files.md](files.md): files to and from clients.
- [openapi.md](openapi.md): the description of your API.
- [versions.md](versions.md): `@versioned`, an old and a new form of a route side by side.
- [asyncapi-authzen.md](asyncapi-authzen.md): your events described, and "may this user do this?" for other systems.
- [languages.md](languages.md): texts and errors in the language of the client.

## Data

- [storage.md](storage.md): keep files on this computer or with a cloud provider.
- [replicas.md](replicas.md): reads from a copy of PostgreSQL.
- [row-security.md](row-security.md): the database itself keeps tenants apart.
- [audit.md](audit.md): `audit=True`, the hash chain, `vector2 db audit`.
- [userdata.md](userdata.md): export and erase the data of one person.
- [geo.md](geo.md): shapes in PostGIS, search by place, and OGC API Features.

## Access and rules

- [login.md](login.md): your own accounts, tokens, API keys, with a whole app.
- [oidc.md](oidc.md): accounts of another server, also of another 2.0 app.
- [oauth.md](oauth.md): your app as the login server of other apps, of AI agents and of scripts.
- [sessions.md](sessions.md): the login of a browser in cookies, and when it ends.
- [cookie_sessions.md](cookie_sessions.md): `CookieSession[T]`, a cart or a look in a sealed cookie.
- [guard.md](guard.md): `@guard`, may this call go on.
- [around.md](around.md): `@around`, before and after a handler.
- [roles.md](roles.md): permissions, roles, `allow`, and `only`: which rows a user sees.
- [borders.md](borders.md): what one feature may import of another.

## Background and events

- [flow.md](flow.md): `Send`, `Flow` and `@event`, events inside the app.
- [events.md](events.md): stored events, listeners and live readers across workers.
- [state.md](state.md): `@state`, live data that follows events.
- [jobs.md](jobs.md): work that runs later, with retries, and on a schedule.
- [batches.md](batches.md): many jobs at once, and one job when all have ended.
- [sagas.md](sagas.md): work in steps that can be taken back.
- [locks.md](locks.md): only one worker at a time does a thing.
- [flags.md](flags.md): switch parts of the app on by tenant, user or percent.

## AI

- [report.md](report.md): a failure or a loss of speed in the engine, as a text for its maker. Sent only after a typed yes.
- [advisor.md](advisor.md): why each problem of `check` is bad, ideas, Vector2 AI without a key, or an AI of your choice.
- [ai.md](ai.md): ask a model, and `@agent`: agents that use your routes, with approvals and limits.
- [agent-memory.md](agent-memory.md): agents that remember notes about their user.
- [sandbox.md](sandbox.md): run Python that nobody has checked, isolated (also as a tool of an agent).
- [evals.md](evals.md): `vector2 eval`, cases that an agent must pass, for CI.
- [rag.md](rag.md): answers from your own documents, with their sources.
- [mcp.md](mcp.md): your routes as tools of the AI agents of others (MCP).
- [a2a.md](a2a.md): your agents for other agents (A2A), and asking theirs.
- [mcp_client.md](mcp_client.md), [langchain.md](langchain.md): tools of other servers, and LangChain.
- [experimental-protocols.md](experimental-protocols.md): AG-UI, A2UI, UTCP, OASF and NLWeb, small and off by default.

## Other systems

- [http.md](http.md): calls to other services, with typed answers.
- [csv.md](csv.md): CSV files in and out, with the line of each mistake.
- [webhooks.md](webhooks.md): `@webhook` for signed calls of Stripe, GitHub and others, and calls to your tenants.
- [notify.md](notify.md): tell a user by site, mail, webhook, SMS or push.
- [mail.md](mail.md): send mail over SMTP.
- [mail-in.md](mail-in.md): receive mail as a typed class.
- [payments.md](payments.md): agents pay for a call (x402 and AP2).
- [brokers.md](brokers.md): messages from and to Kafka, NATS, RabbitMQ and others.
- [mqtt.md](mqtt.md): `@on_message` for messages of devices, and events out over MQTT 5.
- [grpc.md](grpc.md): your routes over gRPC.
- [graphql.md](graphql.md): your routes over GraphQL.
- [services.md](services.md): one code base as several services, calls between them, certificates.

## Tools for you

- [tools.md](tools.md): `vector2 new`, `split`, `join`, `explain` and `call`.
- [coding-agents.md](coding-agents.md): `vector2 connect`, so that Codex, Claude Code, Cursor, Copilot or Antigravity write good code here.
- [dev.md](dev.md): `vector2 dev`, which loads only the edited feature again.
- [debugger.md](debugger.md): breakpoints in your app, with VS Code and others.
- [circles.md](circles.md): chains that come back to their start, found and explained.
- [check.md](check.md): `vector2 check` and its JSON.
- [format.md](format.md): `vector2 format`, layout and unused imports.
- [testing.md](testing.md): test an app without a port, as any caller.
- [fuzz.md](fuzz.md): call every route with made-up input and see what breaks.
- [doctor.md](doctor.md): `vector2 audit` (known faults in packages) and `vector2 doctor`.
- [decision.md](decision.md): why the code is as it is, and a warning when that code changed.
- [vscode.md](vscode.md): the VS Code extension, suggestions and safe changes.
- [build.md](build.md): `vector2 build`, one file of your app for a server.
- [container.md](container.md): the container file, for Podman and Docker.
- [windows.md](windows.md): what is different on Windows.
- [dashboard.md](dashboard.md): Pulse in the terminal.
- [otel.md](otel.md): traces and metrics to an OpenTelemetry collector.
- [profiler.md](profiler.md): where the CPU time of a worker goes.
