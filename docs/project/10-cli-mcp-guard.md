# 10 CLI, MCP and Guard

Phases: P13, P14 (CLI), P27 to P30 (agents). Related: [09](09-config-security.md).

## CLI `vector`

Written in Python (`cli/main.py`), because it loads the app to read its operations. The network part of `vector call` is Rust. A command without a finished phase is planned.

| Command | Job | Phase |
| --- | --- | --- |
| `vector new NAME` | Scaffold project: `vector.toml`, first unit, tests, a `.venv` and the docs of the app as files | P13 |
| `vector add PKG` | Add a curated package (see [12](12-packages-release.md)) | P38+ (not in P13: nothing is published yet) |
| `vector call OP` | Call an operation over HTTP/3 | P13 |
| `vector check` | Finds mistakes without starting the app: types, wiring, unit boundaries, settings of every flavor, request data stored on a unit, old docs. A security scan (P26) comes later | P13, grows |
| `vector docs` | Write `docs/api.md` from the code | P13 |
| `vector dev` | Run with local certificate and hot reload | P14 |
| `vector run` | Serve with the settings of release or another flavor | P15 |
| `vector config show`, `diff` | Settings and where they come from | P15 |
| `vector explain` | Injection graph, config sources, route plan | P07 |
| `vector db ...` | Migrations, doctor, analyze, explain | P21 and P23, built |
| `vector secrets init`, `set`, `list`, `remove`, `rekey` | Encrypted secrets, see [09](09-config-security.md) | P16 |
| `vector test` | Test runner | P34 |
| `vector dashboard` | Terminal dashboard | P33 |
| `vector profile` | Profiler | P32 |
| `vector agent setup` | Connect AI tools | P30 |
| `vector release check` | Strict check | P45 |
| `vector doctor` | Environment diagnosis | P13 |
| `vector graph deps|routes` | Print graphs | P33 |
| `vector g unit NAME` | Generators (NestJS style) | P13 |

CLI rules: clear errors with a fix, exit codes (0 ok, 1 failed check, 2 usage), no network calls without a flag. `--json` output for tools comes with P27.

### `vector db` (P21, P23)

All commands accept `--app app.py` and `--flavor dev|uat|release` (default dev).

| Command after `vector db` | Use |
| --- | --- |
| `init` | Create the migrations directory |
| `generate` or `migration create NAME` | Write a snapshot of changed models. Repeat `--rename table.old=new` as needed |
| `status`, `schema diff` | Show pending counts, live drift and model changes |
| `inspect` | Show pending SQL, risks and the approval digest |
| `apply` | Apply the checked files |
| `migrate` | Generate and apply in dev, apply reviewed files elsewhere |
| `baseline` | Adopt matching pre-P21 tables |
| `rollback` | Undo the latest reversible migration |
| `doctor` | Check the primary, replicas, transaction health and migration state |
| `analyze` | Review sequential scans, index hints, repeated page queries and unbounded reads |
| `explain Orders.recent` | Show the base PostgreSQL plan for a declared native page |

The diagnostic commands load the app and use a read-only transaction. Warnings
are advisory. Invalid configuration, unavailable primary and failed checks exit
with status 1. See [database diagnostics](08-orm.md#database-diagnostics-p23-built)
for worker-local counters and limits.

In UAT and release, inspect first and pass `--approve DIGEST` to apply. The digest includes
the database target, flavor, operation and plan. Baseline, rollback and risky dev changes
also require confirmation. Use the digest from the first invocation after reviewing it.
Normal `vector run` does not migrate.

### `vector call`

```bash
vector call Orders.recent limit=2 --token demo
vector call Orders.create --data '{"customer": "Ana"}'
vector call Orders.create --data @order.json
```

- The name comes from `vector explain`. Values go into the path or the query string, where they belong. Mistakes are found before anything is sent.
- `--app` names the app (default `app.py`), `--url` the server (default `https://localhost:8443`).
- Without `--ca`, the certificate of `vector dev` is trusted for this computer, and the public authorities for all others. `--ca` names another one: the server must show exactly this certificate or one that it signed. There is no option to skip the check.
- `VECTOR_TOKEN` is safer than `--token`, because other users of a computer can see arguments.
- The answer goes to standard output. From status 400 on, the exit code is 1 and the status goes to standard error.

### `vector new`, `docs`, `check`, `doctor`

```bash
vector new shop          # files, .venv and docs, about 2 seconds, no network
cd shop && source .venv/bin/activate
vector g unit stock      # features/stock/: models.py, schemas.py, unit.py
vector docs              # writes docs/api.md from the code
vector check             # also says when docs/api.md is old
vector doctor            # Python, engine, system, UDP buffer, curl
```

- Existing files are never replaced. `--no-venv` leaves the `.venv` out.
- The `.venv` gets a real install of the Vector2API that ran `vector new`, so `pip` can upgrade or remove it. Nothing is downloaded. The project names `vector2api` in no dependency file: this was decided before the package was on PyPI (24 December 2026).
- `docs/api.md` lists every operation with its inputs, limits, answer and a `vector call` line. The text of a method goes in too. A file written by hand is kept. OpenAPI is P39.
- `vector check` finds `self.x = ...` in a handler, because all requests share the unit. It does not see changes inside an object, such as `self.seen.append(...)`.
- `vector doctor` says `FAIL` for what an app needs and `warn` for the rest. Only `FAIL` gives exit code 1.

### `vector dev`

```bash
vector dev                      # app.py on https://localhost:8443
vector dev shop/app.py --port 9000
vector call Hello.greet         # trusts the local certificate by itself
```

- Every change of a `.py` or `.toml` file starts a new version. The old one serves until the new one has loaded. With a mistake in the code it goes on, and the error is printed.
- Running requests get one second to finish. After that they are cut off.
- `docs/api.md` is written again when `vector docs` made it once.
- The certificate is in `.vector/`, lasts a year and is made again after 300 days. Git ignores the folder. It is for this computer only.
- Hidden folders and virtual environments are not watched.

## Project modes

`vector new NAME --architecture single|modular|microservices`. Default modular. Microservices is after Linux.

## MCP server (P27)

Run `vector mcp` in the project root. In a local MCP client, set the command
to the absolute path of the project's installed `vector`, set its working
directory to that root and pass `["mcp"]` as arguments. The server exchanges
one JSON-RPC message per line over stdio. It opens no network listener.
It supports initialization through MCP 2025-11-25, including fallback from
newer clients that first attempt discovery. Streamable HTTP is future work.

### Available tools

| Tool | Arguments | Result |
| --- | --- | --- |
| `project_map` | None | Units, contracts, schemas, operation index and architecture |
| `explain` | Optional `unit` | Project or one unit with signatures and dependencies |
| `inspect_unit` | `unit`, such as `Hello` | One unit |
| `explain_contract` | `contract`, such as `Hello` or `Hello.greet` | Contract or member signature |
| `check_architecture` | None | Declared dependencies, duplicate names and cycles |
| `security_scan` | None | Offline source and config findings with codes, lines and fixes |
| `inspect_config` | None | Return known section names and a redaction marker |
| `run_tests` | None, requires `--allow-tests` | Run pytest on a temporary Python source snapshot |
| `check_database` | None, requires `--allow-db-doctor` | Run dev database diagnostics and return command status |
| `create_unit` | `name`, such as `shipping` | Generate a new local unit in a coding session with write access |

The four resources are `vector://architecture`, `vector://contracts`,
`vector://schemas` and `vector://docs`. The docs resource is an operation
index derived from declarations. The prompts are `explain_project` and
`review_change`. Neither takes arguments.

The default session reads static Python declarations without importing the
app. Security scans also parse top-level vector.toml and pyproject.toml.
Results omit raw code, literal values, file paths, docstrings and exception
messages. Declaration names are visible to clients. Keep secrets out of
identifiers. Dynamic wiring can be missed. Check `complete` in architecture
and scanner results before relying on them. Hidden and dependency directories
and symbolic links are excluded. Inspection limits are 4,096 entries, 128
files of up to 128 KiB each, 12 directory levels, 20,000 syntax nodes and
100 findings. Requests are limited to 256 KiB and replies to 1 MiB.

### Executing trusted project code

To run tests, install pytest alongside Vector and use `["mcp", "--allow-tests"]`.
Enable `--allow-db-doctor` independently only after checking the app and its
dev database destination. Both flags grant execution of local project code
with the operator's OS privileges. The process can read files, access the
network or modify data. Use an isolated workspace for anything untrusted.
The client cannot select a command, path, database flavor or environment.

Each child runs with a minimal environment, no inherited credentials and a
30-second deadline. Its output is discarded. The server terminates the
child's process group on exit or timeout. Tests that require extra environment
variables or auto-loaded pytest plugins may behave differently. A completed
doctor command may still have warnings. Run `vector db doctor --flavor dev`
locally for details. Only one request runs at a time.

### Longer-term tool catalog

This table includes planned tools. Editing existing source, live traces
and release actions remain unavailable.

| Category | Tools |
| --- | --- |
| Understand | `project_map`, `inspect_unit`, `explain_contract` |
| Develop | `create_unit`, `modify_operation`, `generate_schema` |
| Validate | `run_tests`, `check_architecture`, `security_scan` |
| Operate | `inspect_runtime`, `analyze_trace`, `check_database` |
| Deliver | `prepare_commit`, `release_check` |

Connecting other MCP servers into Vector (GitHub, docs, database) is listed in [IDEAS.md](IDEAS.md).

## Agent permissions (P28)

Choose the role and access ceiling when starting the local server. The
project and MCP client cannot grant themselves more access. The server
filters tools, resources and prompts during discovery and enforces the
same permissions on direct requests.

```sh
vector mcp --role security --level read
vector mcp --role performance --level execute --allow-tests
vector mcp --role coding --level write
```

| Role | Read project metadata | Run tests | Dev database doctor | Create a unit |
| --- | --- | --- | --- | --- |
| coding (default) | Yes | Opt-in | Opt-in | Write only |
| security | Yes | Opt-in | No | No |
| performance | Yes | Opt-in | Opt-in | No |
| release | Yes | Opt-in | No | No |

The default level is `read`. For compatibility with P27, specifying either
runner flag without a level selects `execute`. Explicit `read` disables
both flags. At `execute` or `write`, each runner still requires its own
flag and a permitted role. Write access alone never enables execution.

`create_unit` accepts a lowercase Python name of up to 64 ASCII characters
and writes only the standard four files in a fresh `features/<name>/`
directory. It refuses links and existing destinations. Inspect any partial
directory after an I/O failure. Review the generated unit before adding
it to the app. There is no raw file, shell, database row or production
access tool. Future data tools must limit records to sanitized test data,
filter logs, traces and profiles, and keep production diagnostics read-only
and disabled by default.

`inspect_config` reads only the top-level vector.toml, reports known sections
and marks recognized sensitive settings as `<redacted>`. It never returns
values or custom keys. Static inspection excludes hidden files including
`.env`, vaults and common credential filenames. Sensitive identifiers are
masked by pattern. Keep credentials out of names because unusual formats
can escape detection.

The pytest runner copies eligible Python sources into a disposable directory.
It omits local configuration, data files and private paths. Filtered Python
tests, unsafe links or exceeded size limits can make the run unavailable.
Success applies only to this snapshot. Run the original suite separately
for full coverage. The dev doctor loads the app from the real project.
Both runners execute trusted code with local user privileges and can reach
files outside their working directory. Use an OS sandbox for untrusted code.

## Guard (P29)

Guard runs in the local Vector process, outside the MCP client. It checks
direct tool calls as well as discovery. Clients have no tool to edit policy,
grant approvals, install packages or run arbitrary commands. This boundary
applies to requests sent through Vector. Other editor tools and programs
running as the operator are outside its control.

| Stage | When | Checks |
| --- | --- | --- |
| Pre-action | Before a tool runs | Permission, security, path rules |
| Live | After successful MCP unit creation or `vector guard live` | Format, annotations, lint, unit boundaries, forbidden imports |
| Task | `vector guard task` | Live checks, security, contracts, migration safety and trusted snapshot tests |
| Release | Before release, planned for P45 | Full strict check |

Operator checks print JSON. ALLOW exits 0, DENY exits 1 and ASK exits 2.
Unknown actions are denied even at write level. There is no MCP path to
unrestricted shell or network access, package installation, production
database selection, changes to Guard or permissions, deployment, destructive
migrations, Git push or merge. The P28 warnings about trusted execution
still apply. Review the dev database destination before enabling the doctor.

### Approving architecture rules

The optional project constitution is `vector.guard.toml` at the project
root. Its only supported fields are lists of up to 64 distinct entries.
For example, this policy blocks a dependency and the database doctor and
requires an operator review for each new unit.

```toml
forbidden_imports = ["legacy.internal"]
deny_tools = ["check_database"]
review_tools = ["create_unit"]
```

Read the file locally. Run `vector guard preview` and compare the returned
digest with `sha256sum vector.guard.toml`. After review, run
`vector guard approve DIGEST` with the exact digest in a terminal under
your control and type `APPROVE` at the prompt. Standard input and the
prompt stream (stderr) must both be terminals. There is no flag or environment setting for
unattended approval. Approvals are local to the checkout.
Changing any byte or removing an approved file blocks
actions until the approved version is restored or a new version is approved.
To remove custom restrictions explicitly, review and approve an empty file.
The default P28 restrictions always remain in effect.

### Reviewing an action

Only `run_tests`, `check_database` and `create_unit` can be placed in
`review_tools`. Denials take precedence. Use the same role, level and
runner flags for the preview and server. For example, review the new name
and project sources before granting the returned `action`.

```sh
vector guard pre create_unit --level write --name shipping
vector guard grant          # at a terminal: the actions that wait
vector guard grant DIGEST   # shows the action, asks for APPROVE
```

The grant matches one call within 10 minutes, bound to the checkout path,
role, level, tool, arguments, approved rules and inspected Python/config
snapshot. The client cannot supply the grant, and no flag takes one. If a task
check asks for review of test execution, review the test sources, grant the
action and rerun `vector guard task`. A program that runs as the operator with
a free shell can do what the operator can.

### Check coverage

Run `vector guard live` after external edits. It checks Python syntax,
indentation tabs, trailing whitespace, final newlines, missing route and
contract annotations, wildcard imports, bare exceptions, writes to shared
handler state, dependency cycles and cross-feature imports. It follows
static imports, including aliases and relative imports. It cannot resolve
dynamic imports or prove type correctness.

Run `vector guard task` only on trusted projects. It also checks P28
security findings, explicit App wiring in app.py, route and contract
declarations, and the P21 migration chain. It rejects malformed snapshots,
unsupported definitions and destructive steps. A passing result preserves
P21's separate approval requirement for review-class migrations. No live
database is consulted. Only after static checks pass does it run the P28
test snapshot. It compares source, config and migration fingerprints
before and after tests. External edits are detected at check boundaries.

## Agent setup (P30)

Run setup at the Linux project root containing app.py or vector.toml.
Activate the project's environment first. Keep the same trusted `vector`
on the client's PATH. Start with a preview for your client.
Codex setup refuses to create a nested AGENTS.md below an existing one.

```sh
vector agent setup claude --dry-run
vector agent setup codex --dry-run
vector agent setup copilot --dry-run
```

Remove `--dry-run` from the chosen command to apply it. The preview checks
the current files and Guard rules and lists the server command and planned
file changes. It starts no server and writes no files. Actual setup probes
the installed MCP server before writing client settings. It checks the
handshake, tool list, access denials and a permitted read when available.
These calls produce ordinary local Guard activity, including deliberate
denials. Setup never runs the project's tests, database doctor or handlers.

| Client | Server config | Instructions | Pre-tool and live hooks |
| --- | --- | --- | --- |
| Claude Code | `.mcp.json` | `CLAUDE.md` | `.claude/settings.json` |
| Codex | `.codex/config.toml` | `AGENTS.md` | `.codex/hooks.json` |
| VS Code Copilot harness | `.mcp.json` | `.github/copilot-instructions.md` | `.github/hooks/vector.json` |

The default command is `vector mcp --role coding --level read`. Choose
the [role and ceiling](#agent-permissions-p28) explicitly to grant more
access. For example, to enable only test execution for the security role
in a trusted project, preview the following command.

```sh
vector agent setup codex --role security --level execute --allow-tests --dry-run
```

Write access requires the coding role. The dev doctor requires a separate
`--allow-db-doctor` opt-in and a permitted role. **Claude Code and Copilot
share the same Vector entry and permissions.** Setup refuses conflicting
entries. To change an existing grant, review and remove the old Vector
server entry locally before repeating setup. Never store a one-time
Guard approval in client configuration.

Setup merges supported JSON and TOML files and appends a marked instruction
block. A matching repeat leaves client files unchanged. Resolve conflicting
settings, edited instruction blocks, unsupported JSON comments or duplicate
keys before retrying. Each file must be regular, unlinked, UTF-8 and no
larger than 256 KiB. Setup rejects unsafe links and detects stale content.
It stages changes and attempts rollback on errors. Avoid concurrent edits
and inspect the files if setup is interrupted.

Restart the client at the project root. Review the generated files, trust
requests and hook settings in the client. Setup does not grant client trust,
install extensions, edit global profiles or prove the editor loaded the
files. The Copilot target uses the native workspace configuration. Older
editor-managed `.vscode/mcp.json` entries are left alone.

Before a supported tool runs, the client calls `vector agent hook CLIENT --pre`.
It refuses edits that name `vector.guard.toml`, `.vector/guard`, `.mcp.json`,
`.codex`, `.claude/settings.json`, `.claude/settings.local.json`, `.github/hooks`,
`.github/copilot/settings.json` or `.github/copilot/settings.local.json`. It also
refuses shell commands that explicitly name these paths, `--approve-action`,
`guard approve`, `guard grant`, `agent apply` or `agent reject`, however Vector is started.
The check removes quotes, shell line continuations, backslash and backtick
escapes and `.` or `name/..` path segments in visible commands, and reads an
argument list as one command. It does not expand variables, globs or `cd`, so
it is a guard rail, not a boundary. It can also block commands that only read
the protected paths. The hook retains no input
and gives a fixed denial reason.

- **Claude Code.** The hook covers built-in file edits and Bash, PowerShell
  and Monitor commands. Claude documents command tools, including background
  execution, without an interactive stdin option in the built-in shell tools.
  Project pre-tool hooks do not cover shell commands injected by skills.
  The fail-closed hook setting requires Claude Code v2.1.295 or later.
  [Claude Code hooks reference](https://code.claude.com/docs/en/hooks),
  [Claude Code settings precedence](https://code.claude.com/docs/en/settings)
- **Codex.** The hook covers Bash and `apply_patch`. The unified shell tool
  can allocate a PTY and send keystrokes. Later stdin writes to an existing
  session do not run the pre-tool hook again. Direct tool calls from MCP
  Apps and some specialized tool paths do not run the hook. Codex documents
  `.codex/config.toml` and `.codex/hooks.json` as its project layers. Protecting
  `.codex` also covers those files in trusted subfolders.
  [Codex hooks reference](https://developers.openai.com/codex/hooks),
  [Codex configuration precedence](https://developers.openai.com/codex/config-basic),
  [Codex shell guide](https://developers.openai.com/cookbook/examples/gpt-5/codex_prompting_guide)
- **Copilot.** The repository hook format also works in Copilot CLI, whose
  shell tools support writing input into active sessions.
  The VS Code agent can run commands in the integrated terminal and can send
  input to foreground and background terminals when those tools are enabled.
  The hook checks supported tool requests, including terminal input with a
  visible command. A timeout falls through to the client's normal permissions.
  Copilot reads both project Copilot settings files and both project Claude
  settings files for inline hooks.
  [Copilot CLI command reference](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference),
  [Copilot CLI configuration](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference),
  [Copilot hook reference](https://docs.github.com/en/copilot/reference/hooks-reference),
  [VS Code foreground terminal support](https://code.visualstudio.com/updates/v1_116),
  [VS Code hook configuration](https://code.visualstudio.com/docs/agent-customization/hooks)

These safeguards do not form an OS boundary. Hooks see tool requests,
with limited visibility into shell expansion, subprocesses, filesystem
aliases and clients that do not load project hooks. A terminal check alone
cannot distinguish operator keystrokes from agent-provided terminal input.
Use an operator terminal outside the agent's control for approvals and
enforce stronger isolation through OS permissions.

Post-tool hooks call `vector agent hook CLIENT` for Claude edits, Codex
patches or Copilot tool events. They run the live check and report finding
codes without including tool input. They cannot undo edits. Run
`vector guard live` for details and use `vector guard task` on trusted
projects to run the task checks.

## Agent activity monitor (P29)

Use `vector guard activity` to read the last 128 events in chronological
order. They contain UTC timestamps, stages, fixed action names, decisions
and up to 16 finding codes. Rule approvals also record the digest. Arguments,
source, row values, command output and raw error messages are omitted.
An ALLOW at the pre stage means permission to attempt a tool. Check the
result event for its outcome.

The local store is `.vector/guard/state.json`. Keep `.vector/` out of
version control. Guard requires an operator-owned Linux project directory
without group or public write permissions. On other systems `vector mcp`
stops at startup with "vector mcp needs Linux"; on Windows, run it in WSL.
It refuses unsafe links and
insecure state permissions. Even read-only sessions need to write audit
events. This bounded local history can be modified by the OS account that
owns it. Dashboard display is future work.

## After Linux

Performance agent (profile, change, benchmark), RedTeam security agents, multi-agent hub, DevFlow (Git, PR, release). See [IDEAS.md](IDEAS.md).
