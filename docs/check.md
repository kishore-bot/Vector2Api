# vector2 check

```bash
vector2 check                      # app.py, flavor dev
vector2 check --flavor release
vector2 check shop.py:api --json
vector2 check --imports            # what each library costs to load (injection.md)
```

It imports the app, so run it on code that you trust. It opens no port and no
database. It looks at the wiring, the contracts, the [borders](borders.md), the
settings of every flavor, who may call each route, and the commands of the
modules.

A `@db` function that the start would refuse is an error here too.

It also says a wrong order of the files of a feature and a table that a route
answers with ([borders](borders.md#the-order-inside-a-feature)).

It goes on after the first problem where that needs no guess: every broken border
and setting, every wrong handler and contract. A mistake in the wiring itself
shows one at a time. The exit code is 1 when there is an error.

## Where the mistake is

`check`, `dev` and `run` show the line of a mistake in the wiring and put `^^^^` under
the word that is wrong. An editor with Vector Studio marks the same word.

```text
error: Greetings.hello: name 'Helo' is not defined
   app.py:13
   |
13 |     def hello(self) -> Helo:
   |                        ^^^^ did you mean Hello?
```

It finds a wrong class, parameter, answer, field, path or option of a decorator. A
mistake inside a function, such as a call with a wrong argument, is the work of a type
checker, such as the one of your editor: `check` does not run your functions.

## Who may enter

Each way that your app opens to everybody (`public=True` on a route, a stream, a
session or `@on_message`) is told once, as `access.public` (level `info`), so a
forgotten `public=True` is seen. A route or work that reaches a model with a rule
of `only` without that permission in `allow=` is the warning `access.only`
([roles](roles.md)). The whole list is in [`vector2 explain`](tools.md).

## Warnings and errors of one code

| Code | Said when |
| --- | --- |
| `db.version` | a `@db` function compares the `version()` field of a row it read without `lock=True`, then writes. Only the plain form `row = get(...)`, `check(row.version == ...)`, later write |
| `db.query` | a `@query` calls a `@db` function that writes, which ends in 500. Calls on `self` and on an annotated attribute or parameter are seen; in a method of yours, only a call that no `if`, loop or `return` stands before |
| `cost.public` | a route with `public=True` and no `rate=` sends mail or asks `AI`: anybody can run up the bill. Told for a call on an annotated attribute or parameter, also through your own services |
| `module.version` | an installed module has another version than the engine. `vector2 update` brings all of them to one version ([modules](modules.md#update)) |
| `mcp.route` | `[mcp]` names a route that does not exist, is public, streams or is in the wrong list (an error: the start stops too) |

## --json

One line, the last one on standard output, for editors and coding agents:

```json
{"format": 1, "problems": [{"code": "border.import", "level": "error",
  "text": "orders imports features.payments.service. ...",
  "at": {"file": "features/orders/unit.py", "line": 2, "column": 1},
  "fix": {"text": "Put what orders needs into features.payments.api ...", "edits": []}}]}
```

`at` has `end_column` when the end of the word is known. `at` and `fix` are `null`
when there is no line or nothing to add. Every problem
has `why` and `ideas`, ways out with the best first ([advisor](advisor.md),
[circles](circles.md)).

For an app that uses `userdata`, the check also names each field that is called
like a person and has no mark: the warning `personal.unmarked`
([userdata](userdata.md)).
