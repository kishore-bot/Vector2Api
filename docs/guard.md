# Guard

`@guard` marks a class that says whether a call may go on. Name it with
`guards=` on a unit, a feature or the app. It runs before every handler there, and a
"no" is answered with 403.

```python
from vector2 import App, Call, command, guard, query, unit


@guard
class ReadOnly:
    def allow(self, call: Call) -> bool:
        return call.method == "GET"


@unit(guards=(ReadOnly,))
class Notes:
    @query(public=True)
    def first(self) -> str:
        return "hello"

    @command(public=True)
    def add(self) -> str:
        return "added"


app = App(Notes)
```

```http
GET /notes/first -> 200 "hello"
POST /notes/add -> 403
```

- `allow` may be `def` or `async def`. Only `True` lets the call pass.
- `False` is a 403. To say something else, raise an error of `vector2.errors`,
  such as `Conflict`. Any other error is logged and is a no.
- `Call` holds `handler`, `method`, `path` and `caller` (None on a public route
  without a caller).
- A guard is made once for the app. Its attributes are injected by type, as in a
  service. It reads data, and never writes.
- Order: token, permission of `allow=`, limits, then the guards of the app, of the
  feature and of the unit. A class that is named twice runs once. Nothing is made
  for a request that a guard refuses.
- Guards belong to routes. A feature with `guards=` cannot give a `@contract`,
  because a contract call would pass them by: put them on its units.
- They do not run for the web paths of modules, or for background work.

For rules about one row, such as "only the owner", use `@rule` of the module
roles.
