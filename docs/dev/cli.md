# 🖥️ CLI: the `vector` command

The `vector` command is defined in `python/vector2/cli/main.py`. Run `vector <command> --help` for the exact text.

Conventions:

- `app.py` is the default app file. Most commands take `[app.py]` or `--app app.py` to pick another.
- `--flavor` is `dev`, `uat` or `release`. Default `dev` (except `vector run`, which defaults to `release`).
- Commands that only look at the app do not need its secrets.
- `vector jobs retry`, `retry-all` and `drop` ask for `--confirm` in `uat` and `release`.

## 🚀 Make and run

| Command | What it does |
| --- | --- |
| `vector new NAME [--shape monolith\|modular\|services] [--no-venv] [--docker]` | Make a project with its `.venv` and docs. |
| `vector g unit NAME` (alias `vector generate unit NAME`) | Add a feature `features/NAME/` with `models.py`, `schemas.py`, `unit.py`. |
| `vector dev [app.py] [--host H] [--port P]` | Serve the app and reload after each change. |
| `vector run [app.py] [--flavor F] [--host H] [--port P]` | Serve the app as `vector.toml` says. |
| `vector call OPERATION [name=value ...]` | Call an operation over HTTP/3. |
| `vector add ADDON...` | Add an add-on: its extra in `pyproject.toml` and a block in `vector.toml`. `--dry-run` writes nothing. |
| `vector remove ADDON...` | Remove an add-on that no code uses. `--dry-run` writes nothing. |
| `vector split FEATURE` | **Plan** moving a feature into its own service. Writes nothing. |
| `vector join SERVICE` | **Plan** moving a service back into the monolith. Writes nothing. |

`vector call` flags:

| Flag | Meaning |
| --- | --- |
| `--app app.py` | File or module with the app. |
| `--url URL` | Base URL. Default: `https://localhost` with the port of `[server]` in `vector.toml`. Give it when the server was started with `--port`. |
| `--data JSON` or `--data @file.json` | JSON body. |
| `--token T` | Bearer token. Or set `VECTOR_TOKEN`. |
| `--ca FILE` | Certificate to trust. For `localhost`, the dev certificate in `.vector/cert.pem` is trusted automatically. |
| `--timeout S` | Seconds (default 10). |
| `--json` | Print status, time and body as JSON. |
| `--load N` | Call N times (1 to 1000). Prints count, errors, p50 and p95 (with `--json`). |

Example:

```sh
vector call Hello.greet name=Ana                         # dev server, dev certificate
vector call Orders.one id=... --token "$VECTOR_TOKEN"     # a route that needs a caller
```

`vector dev` and `vector run` also take `--host` and `--port`, which replace `[server] host` and `port`.

`vector build --native` writes `.vector/native/app.manifest`, and `vector2-server MANIFEST` serves the native parts of the app with no Python in the process. It speaks HTTP/3, and also HTTP/1.1 and HTTP/2 on the same port when `[server] http_tcp = true`, as `vector run` does. Without `--cert`, `--key` or `[server] cert` and `key`, the dev flavor uses the dev certificate of `vector run` in `.vector/cert.pem` (made when missing). Other flavors refuse to start without a certificate.

### Which server `vector run` starts

`vector run` writes `.vector/native/app.manifest` again from the app it just loaded, so the file is never old. If no part of the app needs Python, the process turns into `vector2-server`, the Rust server, with the same host, port, certificate and key. It prints one line to stderr that says so. Then stdout says `ready PORT`, not `listening on ...`.

In every other case the Python host serves, as before, and the line names the reasons. The Python host serves when:

- a route has a Python handler, or a part of the app runs Python (jobs, start and stop hooks, and the protocols that `vector build --native` lists);
- `[server] workers` is more than 1 (the release flavor of `vector new` sets 2);
- `[pulse]` is on, or `[database] replicas` are set;
- a provider function of the app opens at start (`App(provide=[...])`);
- `vector build --native` would refuse the app (another database than PostgreSQL, for example);
- the computer is not Linux, or `vector2-server` is not installed, or it cannot start.

`vector2-server` is found next to Python (the venv), then on `PATH`, then in `VECTOR2_SERVER_BIN`. Install it with `pip install "vector2api[native]"` (Linux wheels only). The one next to Python must have the version of `vector2api`, or the Python host serves. One from `PATH` or `VECTOR2_SERVER_BIN` is not checked: an old one refuses a newer manifest and stops.

After the switch no Python runs: what the app module does when it is imported (logging setup, threads) does not continue, and errors of pages go to stderr, not to Python logging. To always use the Python host, set `native = false` in `[server]`. A project folder that cannot be written also keeps the Python host. `vector dev` never switches.

## ✅ Check and explain

| Command | What it does |
| --- | --- |
| `vector check [app.py] [--json]` | Find mistakes without starting the server. After a clean static scan it imports `app.py`, so run it only on code you trust. It also [warns about the structure](project-shapes.md#warnings), and still passes. |
| `vector explain [app.py] [OPERATION] [--json] [--borders]` | Print how the app is wired. `OPERATION` shows one, for example `Orders.place`. `--borders` checks the borders between features. |
| `vector graph deps\|routes` | Static dependency or operation declarations. |
| `vector docs [app.py]` | Write `docs/api.md` from the code. |
| `vector export [FORMAT] [app.py] [--output PATH] [--asyncapi]` | Export the API. `FORMAT`: `openapi`, `postman`, `bruno`, `proto` or `graphql`. `--asyncapi` writes the AsyncAPI 3.0 event description. In dev the server also answers the OpenAPI file at `GET /openapi.json` (`[server] openapi`). |
| `vector doctor` | Check that this computer can run Vector2API. |
| `vector audit` | Check the public `uv.lock` and `Cargo.lock` packages online with OSV. |

## ⚙️ Config and secrets

| Command | What it does |
| --- | --- |
| `vector config show [--flavor F]` | All settings of one flavor, and where they come from. |
| `vector config diff FIRST SECOND` | What two flavors do differently. |
| `vector config explain KEY [--flavor F]` | Where one value comes from, for example `shop.currency`. |
| `vector config check [--flavor F] [--json]` | Run the rules of each flavor. No app start. |
| `vector secrets init` | Make the key of a flavor. |
| `vector secrets set NAME` | Store a secret. Asked for, or read from standard input. |
| `vector secrets list` | Show the names. |
| `vector secrets remove NAME` | Remove a secret. |
| `vector secrets rekey` | New key, and encrypt everything again. |
| `vector secrets rotate` | New key. The old key still opens values until `retire`. |
| `vector secrets retire` | Remove the old keys, once every value has the new key. |

Each `secrets` command takes `--flavor F` and `--app app.py`.

## 🗄️ Database

`vector db` takes `--app`, `--flavor`, and (for changing steps) `--approve DIGEST` or `--rename OLD=NEW`.

| Command | What it does |
| --- | --- |
| `vector db doctor` | Connections, replication, migrations and long transactions. |
| `vector db analyze` | Query plans, table scans and missing indexes. |
| `vector db explain Unit.name` | The PostgreSQL plan of a native page. |
| `vector db init` | Set up migrations for this project. |
| `vector db status` | Applied and pending migrations. |
| `vector db schema diff` | Compare the database with the models. |
| `vector db migration create NAME` | Create a named migration. |
| `vector db generate` | Generate a migration from the models. |
| `vector db inspect` | Review pending changes and their SQL. |
| `vector db apply` | Apply pending migrations. |
| `vector db migrate` | Generate and apply changes. |
| `vector db rollback` | Reverse the last migration, if possible. |
| `vector db baseline` | Adopt an existing database, after review. |

## ⏱️ Jobs

`vector jobs` takes `--app` and `--flavor`.

| Command | What it does |
| --- | --- |
| `vector jobs run [--workers N]` | Run background jobs without HTTP. `N` is 1 to 64. |
| `vector jobs list [--limit N]` | Job status, no payloads. |
| `vector jobs dead [--limit N]` | Dead letters, no payloads. |
| `vector jobs retry ID [--confirm ID]` | Requeue one dead job. |
| `vector jobs retry-all NAME [--confirm NAME] [--batch-size N]` | Requeue dead letters of one job name. |
| `vector jobs drop ID [--confirm ID]` | Remove one job (by its UUID) with no active lease. |

## 🧪 Test

```sh
vector test                         # all tests in tests/
vector test tests/test_orders.py -k cancel
vector test --integration --coverage
```

| Flag | Meaning |
| --- | --- |
| `TEST...` | Paths of tests. |
| `--app app.py` | App used by `--database`. |
| `--database` | Start a fresh PostgreSQL test cluster. |
| `--jobs N` | Run independent tests in parallel (pytest-xdist). |
| `--replay` | Rerun the previous failures. |
| `--watch` | Repeat after Python or config changes. |
| `--coverage` | Python coverage (pytest-cov). |
| `-k EXPRESSION` | pytest name expression. |
| `--integration`, `--contract`, `--security`, `--performance` | Select tests with that mark. |

## 🔍 Observe and profile

| Command | What it does |
| --- | --- |
| `vector dashboard [--once] [--view V] [--width C] [--height R]` | Local Pulse metrics and traces. `V`: `runtime`, `traces`, `deps`, `database`, `security`. |
| `vector pulse [--limit N] [--route PATH]` | Recent execution records, as JSON. `--route` keeps one route. |
| `vector pulse --follow` | One JSON line a second until the reader closes the pipe: `{"version": 1, "live": [...], "records": [...], "notice": ""}`. `live` holds the current worker samples (request rate, CPU, memory); `records` only the records that came since the line before. The first line skips the records already kept. When more than 200 came in a second it reads further back. A worker numbers the records it keeps 1, 2, 3, …: when the numbers jump, or nothing read before is still kept, some records were dropped before they were read (by the worker's ring or by `[pulse] retention`), and `notice` says so. The VS Code extension reads it for its live logs. |
| `vector profile MODE [app.py] [--seconds S] [--port P] [--output HTML]` | Profile a local worker. `MODE`: `cpu`, `memory`, `concurrency`, `io`. |

## 🤖 Agents, Guard and MCP

| Command | What it does |
| --- | --- |
| `vector agent setup CLIENT [--dry-run] [--role R] [--level L] [--allow-tests] [--allow-db-doctor]` | Project MCP config, instructions and hooks. `CLIENT`: `claude`, `codex`, `copilot`. |
| `vector agent hook CLIENT --pre` | Run a client Guard hook. |
| `vector agent propose FILE` | Stage a reviewed change from a JSON file. |
| `vector agent list` | Proposed changes and their checks. |
| `vector agent apply ID` | Apply one proposal, after you type `APPROVE`. |
| `vector agent reject ID` | Reject one pending proposal. |
| `vector agent task start NAME --allow PATH` / `show` / `end` | Limit the files an agent may change. `start` and `end` ask you to type `APPROVE`. |
| `vector decision add TITLE --why TEXT [--kind lesson] [--about NAME] [--replaces ID]` | Write down why the code is as it is, in `docs/decisions/`. |
| `vector decision list` / `confirm ID` | Decisions and the code that changed since. Confirm one that is still right. |
| `vector mcp [--app app.py] [--expose UNIT.METHOD] [--role R] [--level L]` | Serve the project to a local MCP client over stdio. |
| `vector guard live` | Bounded source checks of the project. |
| `vector guard preview` | Print the digest of the current Guard rules, to review. |
| `vector guard activity` | Print the recorded Guard events. |
| `vector guard task` | Check the project, then run its tests on a copy in a sandbox. An ASK waits for `vector guard grant`. |
| `vector guard approve DIGEST` | Accept the reviewed rules. Needs an interactive terminal; type `APPROVE`. |
| `vector guard grant [DIGEST]` | List the actions that wait for approval, or grant one for 10 minutes, once. Needs an interactive terminal; type `APPROVE`. |
| `vector guard pre TOOL [--unit U] [--contract C] [--name N]` | Check one tool request. |
| `vector ai schema` | Print the AI ledger SQL. |
| `vector ai eval CASES.json [--baseline FILE] [--threshold 0.9] [--tolerance 0]` | Score recorded AI cases. |
| `vector rag schema` / `vector rag upgrade` | Print the retrieval migration SQL (fresh, or v1 upgrade). |

See [AI and MCP](ai-and-mcp.md) for the flow.

## 🚢 Release (maintainers)

`vector release check` verifies a local release and writes its CycloneDX SBOM. Its required flags are `--native-root`, `--previous-api`, `--wheel`, `--rebuilt-wheel`, `--min-coverage` and `--sbom`. Optional: `--app`, `--approve-migration SHA256`, `--licenses FILE`, `--allow-license PURL`.

## ❓ Help

```sh
vector --help
vector db --help
vector secrets set --help
```
