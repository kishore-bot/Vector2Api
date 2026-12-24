# From FastAPI

Use the [Shop example](../../examples/shop/README.md) to migrate one route
at a time. It includes a real PostgreSQL schema, two tenants, a stock
provider, and an HTTP test.

| In a FastAPI project | In the shop |
| --- | --- |
| An `APIRouter` and dependencies | The `Orders` unit. Its typed `Db` and `Stock` fields are injected. |
| A Pydantic model and an ORM model | An `Order(Model, tenant=True)` for persisted rows. `NewOrder` is a smaller dataclass for write input. |
| An async transaction dependency | `@command` opens the transaction and commits after the handler returns. |
| A read endpoint assembling joined rows | Use `Db.load` with a typed projection. See [relation loading](data.md#a-row-with-its-children-load). |
| A partial update using `exclude_unset` | The `edit` command uses `PATCH` and an `EditDraft` dataclass. Omitted and null fields both leave the corresponding nonnullable property alone in this example. |
| A pytest fixture implementing the application's providers | `@app_test` injects a running `TestApp`, and `Fake[T]` replaces selected providers for one test. |

## Run the same example

From `examples/shop`, follow the [database setup](../../examples/shop/README.md#run-it).
Use `vector dev --sql` to see the statements behind a request and
`vector export openapi app.py` to compare the contract with the previous API.
Run `python -m pytest tests/test_shop_example.py` from the repository root.

The placed-order handler reserves stock before writing. The `/orders/recent`
route runs the declared page in Rust. The handwritten
`PATCH /orders/{id}/draft` takes a row lock, checks the draft state and
updates supplied fields. An application can keep all three styles in one
unit while migrating.

## Common request errors

- **400** means the path, query, or body failed validation. Use the field
  list to locate the value and check the required JSON field names and types.
- **401** means the request needs a valid bearer token. **403** means the
  caller needs the permission declared on the route.
- **404** also covers a row outside the caller's tenant.
- **409** commonly means stale data or a conflicting state. Reload the record
  before retrying a version-checked write.

Set `[server] errors = "problem"` to use RFC 9457 from both the Python
host and standalone server. See [Routing and web](routing-and-web.md#error-responses).

## Keep blocking work off the event loop

Use async I/O in an async handler. Mark synchronous I/O with `@on(blocking)`
and use `@on(cpu)` for CPU-bound work where it fits the process-pool
restrictions. The development server reports handlers that occupy the loop
for too long. See [Coroutines and Flow](coroutines-and-flow.md).

## Extra parts and durable work

Use a raw multipart route when a request contains a file and JSON
metadata. The upload reader returns text parts in `form.values`. Decode
the metadata with `json.loads` and validate its fields before storing the
file. The [multipart test](../../tests/test_http_contract_modes.py)
exercises the two parts in one HTTPS request.

For durable tasks, use the PostgreSQL job queue instead of an in-memory
background callback. The [recovery example](background.md#recover-a-job-after-a-worker-exits)
shows what to check after restarting a worker.
