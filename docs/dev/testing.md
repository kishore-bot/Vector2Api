# 🧪 Testing

Vector2API tests are normal pytest tests. `vector test` runs them with the right options. Tests that use the database need PostgreSQL.

## ▶️ Run

```sh
vector test                          # tests/ (all)
vector test tests/test_orders.py
vector test --integration            # only tests marked integration
vector test --database --jobs 4      # fresh PostgreSQL cluster, 4 workers
vector test --coverage --watch       # coverage, repeat on change
```

Plain pytest also works: `python -m pytest`.

## 🏷️ Marks

`vector test` knows four marks (`MARKERS` in `python/vector2/cli/test_command.py`):

| Mark | Flag |
| --- | --- |
| `integration` | `--integration` |
| `contract` | `--contract` |
| `security` | `--security` |
| `performance` | `--performance` |

## 🌐 Test the app over HTTP

`vector2.testing.TestApp` starts your `App` on a temporary loopback port with a local certificate, and calls it over HTTP/3. Each call goes through the same checks as a real request.

```python
import pytest

from orders import app
from vector2.testing import TestApp, expect, scenario


@pytest.mark.integration
@scenario
async def ordering_a_product():
    async with TestApp(app) as client:
        response = await client.call("Orders.create", token="demo", data={
            "customer": "Example",
            "lines": [{"product": "Keyboard", "quantity": 2, "price": "25.00"}],
        })
        expect(response).success()
        order = response.json
        expect(await client.call("Orders.one", {"id": order["id"]}, token="other")).failure(404, "E_NOT_FOUND")
        expect(await client.call("Orders.one", {"id": order["id"]})).failure(401, "E_UNAUTHORIZED")
```

This is the example from `examples/test_orders_scenario.py`. Run it with `vector test examples/test_orders_scenario.py`.

| Helper | Meaning |
| --- | --- |
| `TestApp(app)` | Async context manager. `call(operation, arguments, token=..., data=...)` returns a `Reply`. |
| `TestApp.run_due_jobs(max_jobs=...)` | Run the jobs that are due now. |
| `TestApp.published_events()` | Events published during the test. |
| `TestApp.advance_jobs(by)`, `advance_cache(by)`, `clear_cache()` | Move time for jobs and cache. |
| `expect(reply)` | Checks: `.success()`, `.failure(status, code)`, `.equals(value)`. Each returns the expectation, so you can chain. |
| `@scenario` | Turns an async function into a test. |
| `Reply.json` | The body as Python data. |

Pass `provide=[...]` to `App` to replace a dependency in tests, for example a fake `Store` or `Shop("EUR")` settings.

## 🗄️ Database fixtures

`tests/conftest.py` gives:

| Fixture | Meaning |
| --- | --- |
| `database` | An empty PostgreSQL database for one test. Uses the `postgres` session fixture. |
| `postgres` | A PostgreSQL server for the whole run. |
| `replica` | A primary and a standby, for replication tests. |
| `tls` | Certificates for HTTP/3 tests. |

Run them with `vector test --database`, which provisions a fresh cluster. The repository also has `tests/postgres.sh` and `tests/replica.sh`; read them before you run them.

## 📊 What the repository tests

The `tests/` folder has the framework's own tests: unit tests, PostgreSQL tests (`test_repo.py`, `test_audit.py`), protocol tests (`test_a2a.py`, `test_agui.py`, `test_cloudevents.py`, `test_ogc_features.py`), storage tests (`test_storage_*.py`), job tests (`test_jobs.py`, `test_job_*.py`), and Guard tests (`test_guard*.py`). The `bench_*.py` files are benchmarks, not correctness tests.

> [!TIP]
> A test that needs a feature only runs when its extra is installed. Use `uv sync --extra <name>` first.

## 🪟 Windows

The Windows CI job (`wheels.yml`, job `tests`) installs the built wheel in a clean venv and runs `tests/` on it, with `-W error`. Only anyio, pytest and pytest-timeout are added. The `vector dev`, `vector test`, `vector run`, `vector call`, `vector doctor` and `vector profile` refusals run there. Tests that need Linux are skipped with a stated reason: PostgreSQL (`VECTOR_TEST_POSTGRES=skip`), curl with HTTP/3, symbolic links when the user cannot create them, gcc, and the Linux namespaces of `vector test --database`.

On Windows, use `Ctrl+Break` (`CTRL_BREAK_EVENT`) to stop a test process started in its own process group. Windows cannot send SIGTERM to a process, and `taskkill /T` ends a whole tree.
