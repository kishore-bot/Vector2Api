# Around

`@around` marks a class that runs before and after a handler. Name it with
`around=` on a unit, a feature or the app.

```python
import logging
from collections.abc import AsyncIterator

from vector2 import App, Call, around, query, unit


@around
class Timing:
    async def around(self, call: Call) -> AsyncIterator[None]:
        logging.getLogger("app").info("%s starts", call.handler)
        try:
            yield
        finally:
            logging.getLogger("app").info("%s ends", call.handler)


@unit(around=(Timing,))
class Notes:
    @query(public=True)
    def first(self) -> str:
        return "hello"


app = App(Notes)
```

```http
GET /notes/first -> 200 "hello"
```

- Write one `yield`. Code before it runs before the handler, code after it runs
  after. It cannot change the answer.
- The order is app, feature, unit: the app is the outermost. It runs after the
  guards and the rules.
- In a `@command` it is inside the transaction, so an error after the `yield`
  takes the writes back. In a `@query` it cannot write.
- An error of the handler comes out of the `yield`. It is raised again even when
  the around catches it.
- The same limits as for [guards](guard.md) apply: routes only, and not on a
  feature that gives a `@contract`.
