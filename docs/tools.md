# vector2 new, split, join, explain and call

## new: an app that starts

```bash
vector2 new shop                          # shape modular
vector2 new shop --shape services
vector2 new shop --from FOLDER            # wheels of a folder, no network
vector2 new shop --no-install             # only the files, no network
vector2 new shop --no-container           # without Containerfile
vector2 new container                     # adds it to the app of this folder
```

The folder `shop` must not be there, or be empty. It gets `vector.toml`,
`app.py`, `features/greetings/`, `pyproject.toml`, `.gitignore`, `AGENTS.md`,
`Containerfile` and `.dockerignore` (with shape `services` also `compose.yaml`).
See [container.md](container.md).
The app is the same in every shape; only `vector.toml` differs.

- **The name** is a plain name of small letters, digits, `_` and `-`: no path,
  no word of Python, no module of its standard library.
- **`.venv`** is made with uv, or with pip after a warning. It gets the engine and
  `pytest` from PyPI, and the modules from the release with their hash
  ([modules.md](modules.md)). With `--from` everything comes from that folder (the
  engine, its modules and `uvloop`) and no index is asked. An engine that you built
  yourself needs `--from`; without it `.venv` stays empty and the command says what is left.
- **A test** (`test_greetings.py`, with `vector2.testing`) is written only when
  the module `testing` can be had: it is in the release, in the folder of `--from`, or
  installed. It is then in use in the flavor `dev` only.
- **Shape `services`** needs the module `remote` for `vector2 dev` and `run`
  (not for `check`). It is put into use only when it can be had; else run
  `vector2 install remote`.
- **Afterwards** the engine is in `.venv`: run `.venv/bin/vector2`
  (`.venv\Scripts\vector2` on Windows), not the `vector2` that made the app.
- `vector.toml` names no flavor but `dev`. `uat` and `release` need certificates
  first ([settings](settings.md)); the container needs the one of `release`.

## new feature

```bash
vector2 new feature orders
vector2 new feature orders title:str price:Decimal paid:bool
vector2 new feature orders --service billing    # in an app with several services
```

When a database module is in use in the flavor `dev`, the feature has all its
files, and they work:

```text
features/orders/
  __init__.py      orders = Feature(Orders)
  unit.py          the paths, who may call them, success= and errors=
  dto.py           NewOrder, OrderOut, OrderPage: what comes in and goes out
  service.py       the rules of the business
  repo.py          the @db functions
  model.py         the table; private to the feature
  errors.py        OrderNotFound
  test_orders.py   a test of each route (with the module testing)
```

| Route | Who | Answer |
| --- | --- | --- |
| `POST /orders` | `orders:write` | 201, `Location` |
| `GET /orders?size=&cursor=` | `orders:read` | a page |
| `GET /orders/{id}` | `orders:read` | one, or 404 |
| `PUT /orders/{id}` | `orders:write` | the changed one, or 404 |
| `DELETE /orders/{id}` | `orders:write` | 204, or 404 |

- **Fields** go on the command line: `vector2 new feature orders title:str
  price:Decimal paid:bool "note:str|None"`. The types are `int`, `float`, `str`,
  `bool`, `bytes` (at most 64 KiB), `date`, `datetime`, `UUID`, `Decimal`,
  `list[TYPE]` (not of `bytes`), and each with `|None` for a field that may be
  left out. They go into `model.py`, `dto.py` and the test; a wrong one is
  refused and nothing is written. Without fields there is a `title`.
  `id`, `tenant_id`, `created`, `key`, `now`, `model`, `version`, words of Python
  and names of the types cannot be fields.
- The table has `id`, the fields and `created`, and `tenant_id` when another table
  of the app says `tenant=True`. No answer has `tenant_id`.
- **Who calls.** Every route asks for a permission. When no module in use says
  who calls, `app.py` also gets `tokens=` with one random token for `dev`, and
  the command prints it. Outside `dev` the app refuses `tokens=`: add a login
  module and remove them. An app that has `tokens=` keeps them; give a token the
  two permissions.
- **Tests** run on a database with `test` in its name only, and empty it.

**Without a database module** there is no `model.py` and no `repo.py`: the
service keeps the rows in memory, each worker its own, and a restart empties
them. The routes are the same. The command says how to get a table: add the
database, delete the feature and its two places in `app.py`, and make it again.

**`--small`** writes only `__init__.py`, `unit.py` and `service.py` with one
route, and its test. `vector2 new NAME` makes its first feature like this.

It adds the feature to `App(...)` in `app.py`, and in a split app to one service.
No file of another feature is changed, and no file is written over. When
`app.py` does not have exactly one `App(...)` call, or already uses the name, it
is left alone and the command says what to add.

## split and join

```bash
vector2 split orders --dry-run     # shows the change of vector.toml
vector2 split orders               # orders becomes a service of its own
vector2 join orders --into main    # and back
```

`split` gives a feature its own `[services.NAME]`; the first time, the other
features go into `[services.main]`. It adds the module `remote` to the modules in
use when it is installed, and else says how to install it. `join` moves the feature into another service (`--into` when there is more
than one). When one service would be left, the app is `modular` again.

Only `vector.toml` changes, and comments stay. A plan for the data is written to
`plans/`: which tables each service owns, who reads them, and what to do by hand.
**No data is moved and no migration runs.** Both commands import the app, so run
them on code that you trust.

`split` refuses, before it writes, what would stop the split app:

- a monolith (make it `modular` and clean for `vector2 check` first);
- `[server] workers` above 1;
- a feature that asks a contract of another without naming it in `needs=`;
- an event that crosses services without `durable=True`, or without a broker in
  `[events] forward`;
- `[flavors.F.services]` or `[flavors.F.shape]`, and ways of writing the file
  that it cannot change safely.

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

When the call is refused, it says how far it came. The app answers nothing more than
before; only a call from this computer to an app in `dev` gets these lines:

```text
403 in 2.1 ms
  route      ok       /orders/{id}
  login      ok       a known caller
  permission REFUSED  orders.read is missing
```

`--json` prints `{"format": 1, "status": 200, "time_ms": 3.1, "headers": [...],
"body": "...", "cut": false, "way": [{"step": "route", "ok": true, "said": "...", "ms": 0.01}]}`. Any status is an answer (exit code 0); `error` is
set when none came (exit code 1). A body over 1 MiB is cut; over 8 MiB it is an
error. So is an answer that does not end within 60 s, such as a stream that never
ends; `--wait 600` waits longer, such as for a look with the [debugger](debugger.md). A `GET` or `HEAD` does not read standard input.

## For writers of modules

- `serve = "routes"` in a `[[commands]]` table: every word of the command needs
  only the routes of the app. Only that module is opened, so it may use only
  `engine.*` services. `vector2 api export` is one.
- `engine.auth/1` says how one signs in, as JSON: the cookie of `[auth]`, and for each auth module the values of
  the settings that its `[auth] tells` names, for its section and each entry. Never a secret in `tells`.
- `engine.routes/1` asked with `["page"]` adds JSON with the `tag` and `about` of the unit, `fresh` and the
  `webhooks` that the method sends.
- `engine.events/1` lists the events: `[name, durable, shared, sent, read,
  schema]`, where `schema` is the JSON Schema of one event or NULL.
- `engine.routes/1` asked with `["body"]` adds a twelfth value to each row: the
  name of the parameter that is the body, or NULL.
