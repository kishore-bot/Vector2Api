# Fuzz the routes of an app

`vector2 test --fuzz` calls every route of your app with input made from its
declared types and reports what breaks.

```sh
vector2 install testing
vector2 test --fuzz
```

It needs the module `testing` in `[modules] use` of the flavor `dev`
([testing](testing.md)).

| Word | Meaning | Default |
| --- | --- | --- |
| `--app app.py[:name]` | the app | `app.py` |
| `--seconds N` | time for the run; trying the findings again may take as long | 60 |
| `--cases N` | cases for each route | 100 |
| `--seed N` | other values | 0 |
| `--route 'GET /path'` | one route, or `Unit.method` | all |
| `--case N` | one case of that route | |

## The cases

Case 0 sends every field with a value that fits. Case 1 sends only the required
fields. Each later case makes one place strange: a field, a field of a class in a
class, or an item of a list. It is left out, null, empty, a wrong type, one below
or above its limit, at its limit, long, unusual Unicode or a NUL. The same seed
gives the same cases.

The caller holds every permission that a route names with `allow=`, in the tenant
`fuzz`. A route that is not public is also called once without a caller.

## Findings

- a status 5xx;
- the process of the app ends;
- no answer within 10 seconds, or the request deadline;
- an answer that does not fit its declared type (the default limits of 4096
  characters and 1000 items are not applied to answers);
- a 2xx without a caller on a route that is not public.

A 4xx is right. One finding of each kind is reported for a route, with the command
that repeats it:

```text
FINDING server error: status 500 E_INTERNAL
  GET /boom (Routes.boom), seed 0, case 0: every field
  repeat: vector2 test --fuzz --app app.py --seed 0 --route 'GET /boom' --case 0
```

With `--case` you also see what the app writes, such as the traceback. The exit
code is 0 without findings, 1 with findings and 2 when nothing was called.

A route under `not reached` never answered 2xx, for example because of a
`Pattern` that the made values do not fit, a guard, or an id that the empty
database does not have. Do not count it as tested.

When the case alone does not show a finding again, for example because it needs
rows that another route made, the command of the whole run is printed. If the app
does not start at all, or you stop the run with Ctrl-C, a test database file may
stay; delete it before the next run.

## Nothing gets out

- Only the flavor `dev`.
- The app runs in a network of its own (`unshare`). Mail, webhooks, payments, HTTP
  calls and brokers cannot connect, also from your own code. A route that needs
  another system may so answer 502, 503 or 504.
- Every database is SQLite, in memory or in a file that is not there yet. The run
  makes the file and removes it at the end. A database on a server is refused,
  whatever its name. So is a `local` file store.

It runs only on Linux (on Windows: inside WSL), where `unshare` may make a user
and a network namespace. Some containers forbid that; then nothing is fuzzed.

What stays open: your own code can still write files on this computer, open
database files of its own, and use Unix sockets on disk. Do not fuzz code that
does so with real data.

## Not covered

Sessions (WebSocket) and streams are listed as left out. So are the paths that
modules serve themselves, such as webhooks, MCP and GraphQL. Jobs and events are
not called.

## Cases from a JSON Schema

`vector2 test --fuzz --fixture order.json [--seed N] [--case 0..9]` only writes
cases for a JSON Schema file in the current folder. It does not load the app.
