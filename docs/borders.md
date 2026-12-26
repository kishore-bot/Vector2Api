# Borders between features

A feature reaches another one only through its `api` module. The app checks the
imports when it starts in `dev`, and `vector2 check` checks them in every flavor.

```text
core/                  shared code; never imports a feature
features/
  orders/
    __init__.py        orders = Feature(OrdersApi)
    api.py             what others may use
    models.py          tables; private
    service.py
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
- the tables (`models.py`) of another feature, and an `api.py` that imports its
  own tables, because it would hand them to others.
- `core/` that imports a feature.

The files of a feature that is a package are read; files named `test_*.py`,
`*_test.py` and `conftest.py`, and folders `tests/`, may look inside.

`[shape] kind = "monolith"` switches off the rules between features. `core/`
still names no feature, and the order unit, service, repo still holds.
