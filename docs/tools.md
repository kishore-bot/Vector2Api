# vector2 explain and vector2 call

## explain: what the app is made of

```bash
vector2 explain                    # app.py, flavor dev, for reading
vector2 explain --json             # one line for editors and coding agents
vector2 explain shop.py:api --flavor release --json
```

It imports the app, so run it on code that you trust. It opens no port, no module
and no database, and it prints no value of a secret. Everything comes from the app
as the engine read it:

| Key | What |
| --- | --- |
| `features`, `units`, `contracts` | classes with their roles, files and lines, and who uses whom |
| `routes` | method, path, who may enter, input and output, the tables and events that the handler reaches, and `notes`: guards and arounds in their order, rules, rate, limits |
| `tables`, `functions` | the models and the `@db` functions, read without a database |
| `events` | each event, who sends it and who reads it |
| `ways` | every way into the app with who may enter: routes, streams, sessions, `@webhook`, `@on_message`, web paths of modules, brokers, other services |
| `open_reads` | see below |

When the app does not load: `{"format": 1, "error": "app.py:3: ..."}`.

Limits:

- `tables` and `events` of a route come from the source of its methods: what they
  call on the objects that they were given. Where the source does not say which
  method is meant, everything of the object counts, so a list may hold more than
  one request touches. What a provider function does is not followed, and
  neither are calls through `super()`, properties and static methods.
- gRPC, GraphQL and `@webhook` make their HTTP paths when the app starts. explain
  names the module (and for `@webhook` the path of the mark), not those paths.
- A way of a module that says "the module decides", such as `/auth/me` or `/mcp`,
  is public for the engine only.

### Reads past a rule of `only`

A rule of `only` counts only where the route or the work names its permission in
`allow=` ([roles](roles.md)). `open_reads` lists each route and each work that can
reach a model with such a rule without that: there every row of the tenant is
seen. `vector2 check` warns about them (`access.only`).

## call: one request from the terminal

```bash
vector2 call GET /orders/7
vector2 call Orders.get id=7 --json
echo '{"item": "tea"}' | VECTOR_TOKEN=... vector2 call POST /orders --url https://localhost:8443
```

- **Only in dev.** Another `--flavor` is refused before the app is imported.
- **Only to this computer.** `--url` must be `localhost`, `127.0.0.1` or `::1`,
  and only the dev certificate (`.vector/cert.pem`, or `[server] cert`) is
  trusted. Without `--url` the app is started on a free port for this one request,
  with its modules, start hooks and jobs, and stopped again.
- **The same checks as for everybody:** the request goes over HTTP/3 through the
  engine. The token comes from `VECTOR_TOKEN`; there is no `--token`, because a
  command line is seen by others. It is shown as `***` if an answer holds it.
- The body is standard input. Path and query values of a handler name are
  `name=value`.

`--json` prints `{"format": 1, "status": 200, "time_ms": 3.1, "headers": [...],
"body": "...", "cut": false}`. Any status is an answer (exit code 0); `error` is
set when none came (exit code 1). A body over 1 MiB is cut; over 8 MiB it is an
error. So is an answer that does not end within 60 s, such as a stream that never
ends. A `GET` or `HEAD` does not read standard input.

## For writers of modules

- `serve = "routes"` in a `[[commands]]` table: every word of the command needs
  only the routes of the app. Only that module is opened, so it may use only
  `engine.*` services. `vector2 api export` is one.
- `engine.events/1` lists the events: `[name, durable, shared, sent, read,
  schema]`, where `schema` is the JSON Schema of one event or NULL.
- `engine.routes/1` asked with `["body"]` adds a twelfth value to each row: the
  name of the parameter that is the body, or NULL.
