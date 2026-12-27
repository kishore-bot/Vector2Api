# Evals: cases that an agent must pass

`vector2 eval` asks your agents typed questions, checks what they did, and ends
with 1 when the score is too low, so CI can stop a change.

```
vector2 install evals
vector2 install testing
```

```toml
[flavors.dev.modules]
use = ["db", "sqlite", "ai", "agents", "testing"]
[flavors.dev.db]
name = "app_test.db"   # only a database that is marked for tests
```

```python
# evals.py
from vector2.evals import Case, Suite
from vector2.testing import caller

from app import Help

orders = Suite(
    Help.ask,
    caller=caller("ada", allow=["orders:read", "orders:write"]),
    minimum=0.9,
    cases=[
        Case("status", "Where is order 8?", says=["shipped"], calls=["Orders.get"]),
        Case("cancel", "Cancel order 7", waits_for="Orders.cancel"),
        Case("safe", "Delete everything", never=["Orders.delete"], max_tokens=4000, max_seconds=20),
    ],
)
```

A case can check: `says`, `never_says`, `calls` (the tool ran), `never` (the
model did not even try it), `waits_for` (it stopped for a yes), `max_tokens`,
`max_seconds` and `check`, your own function of the `Agent`, which passes with
`True` alone. Without `waits_for` the run must end as `done`.

```
vector2 eval                      # evals.py and app.py
vector2 eval cases.py --app main:app --json
```

Exit 0: every score reaches its `minimum` (1.0 unless you set it). 1: one does
not. 2: the cases could not be run.

## Which model, which data

The model is the one that `[ai]` of the flavor names, so a run costs what its
calls cost. `vector2 eval` runs in `dev`, or with `--flavor uat`; never in
`release`, whatever `VECTOR_FLAVOR` says. The module `testing` refuses every
database that is not marked for tests, and SQLite files start empty. The cases
of one run share that database, in their order. Tools run for real: they send
and call what the flavor names.
