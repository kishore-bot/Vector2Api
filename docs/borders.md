# Borders between features

A feature reaches another one only through its `api` module. The app checks the
imports when it starts in `dev`, and `vector2 check` checks them in every flavor.

```text
core/                  shared code; never imports a feature
features/
  orders/
    __init__.py        orders = Feature(OrdersApi)
    api.py             what others may use
    unit.py            paths and who may call them
    dto.py             what comes in and goes out
    service.py         the rules of the business
    repo.py            the @db functions
    model.py           tables; private
  payments/
    ...
```

```python
# features/orders/service.py
from features.payments.api import Payments      # fine
```

Refused, with the file, the line and what to write instead:

- `from features.payments.service import ...`, or anything else of another
  feature that is not its `api`. Relative imports count too.
- the tables (`model.py`, or `models.py`) of another feature, and an `api.py`
  that imports its own tables, because it would hand them to others.
- `core/` that imports a feature.

The files of a feature that is a package are read; files named `test_*.py`,
`*_test.py` and `conftest.py`, and folders `tests/`, may look inside.

`[shape] kind = "monolith"` switches off the rules between features. `core/`
still names no feature.

## The order inside a feature

```text
unit  ->  service  ->  repo  ->  model          dto stands alone
```

A file imports what stands to its right, never what stands to its left, and it
may skip a step: a unit may use a repo, a service may name a table. `vector2
check` alone says what goes the other way, with the file, the line and what to
do. It does not stop a start.

| Code | When |
| --- | --- |
| `border.direction` | `unit.py` imports `model.py`; `service.py` imports `unit.py`; `repo.py` imports the service or the unit; `model.py` imports the repo, service or unit; `dto.py` imports the model, repo, service or unit. |
| `border.table` | A route of a feature answers with a table, also inside a list, a page or a dataclass: every column is sent. Answer with a class of `dto.py`. |

Both are warnings, and in a `monolith` only `info`. A folder of the same name
(`dto/new.py`) counts like the file. `vector2 new feature` makes a feature with
this layout ([tools](tools.md)).
