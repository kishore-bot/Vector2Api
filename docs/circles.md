# Circles

A circle is a chain that comes back to where it started. The engine looks for
every kind of it when the app starts and in `vector2 check`, never for a
request. It shows the shortest path, each circle once, with the file and line
of each step, why it is bad, and ways out with the names of your app.

```text
features/orders/unit.py:12: error: these need each other in a circle: First -> Second -> First. First.second asks Second (features/orders/unit.py:12); ...
  why: None of them can be made first, so the app cannot start.
  idea: Move what First and Second share into a third class, named for that job, and let both ask for it.
  idea: Do not let Second ask for First: pass the id or the value that it needs as a method argument.
```

| Code | What goes round | Stops the start |
| --- | --- | --- |
| `circle.objects` | classes that ask for each other | yes |
| `circle.features` | features that call each other's contracts | yes |
| `circle.modules`, `circle.needs` | `needs` of modules | yes |
| `circle.models` | `Ref` fields that may all not be empty | yes (see below) |
| `circle.cascade` | `Ref(..., on_delete="cascade")` | no |
| `circle.events` | listeners that may send each other's events | no |
| `circle.jobs` | jobs, steps and schedules that may add each other, also by way of events | no |
| `circle.services` | `needs` between services of a split app | no |
| `circle.imports` | files of features and `core/` that import each other | no, unless Python itself fails |

An import circle that breaks the start is shown by `vector2 check` and `vector2
dev` with its path and the ways out.

Warnings are said in the flavor `dev` and by `vector2 check`. The exit code of
a check with warnings only is 0.

## What each kind looks at

- **Events.** `@listen` of event A in a method that may reach `Send[B]`: read
  from its source as `self.m`, `self.x.m` and `parameter.m`, also through
  contracts. A `Send` that only other methods use does not count. A call through
  a local name or a list is not followed.
- **Jobs.** A `@job`, `@step`, undo or schedule, read the same way: it adds a job
  with `.later`, `.batch` (also the job of `then=`) or `.start` of a saga, also
  after `.options(...)`. An added job is not read as part of the one that adds
  it; a direct call is. A saga counts as one, because its steps run one after the
  other. A job or saga that adds itself is not told: that is how one asks for the
  next page. Events and jobs are one graph, so `@listen` of A that adds a job
  that sends A is a circle, told as `circle.jobs`. A job that is added through a
  local name is not seen.
- **Models.** A circle of fields that may not be empty means that no first row
  can be added. A model that points at itself stops too when the database makes
  its key; with a `str` key, which the app gives, it is a warning. A tree that
  cascades to its own branches is normal and is not told.
- **Imports.** Only what runs at the import: not inside a function, not under
  `if TYPE_CHECKING:`, not `lazy`. Files of features that are packages and of
  `core/` are read; other files are not.

## Allowing a warning

On the line of a step, or up to three lines above it:

```python
# vector2: allow circle.events the second listener stops after one round
```

The reason is needed. An error cannot be silenced. In `vector.toml` the same
comment above `[services.NAME]` allows `circle.services`.

## For editors and coding agents

`vector2 check --json` gives each problem with `code`, `at`, `why` and `ideas`
(the best first; `fix` is the first of them). The VS Code extension shows them
on hover, and offers an idea as a quick fix when it carries an edit: today that
is `cascade` to `restrict`. The check leaves its answer in `.vector/check.json`,
which the tool `problems` of the context server reads.

Circles of module `needs` (`circle.modules`, `circle.needs`) are told as text,
with the path: by the start and by `vector2 install`. They are not in `--json`.

A comment on a step that two circles share allows both.

`vector2 check --graph` prints what needs what as a Mermaid graph, with the
circles marked.
