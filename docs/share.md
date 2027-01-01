# Shared reads

`@query(share=True)`: equal requests that arrive while one is computed get its
answer. The handler runs once.

It is for a slow read that many clients want at the same time, such as a report on a
start page: a hundred requests then cost as much as one.

```python
from vector2 import App, query, unit


@unit
class Reports:
    @query(public=True, share=True)
    async def total(self, year: int) -> str:
        return f"total of {year}"


app = App(Reports)
```

```http
GET /reports/total?year=2026 -> 200 "total of 2026"
```

- Equal means: the same route, tenant, user, permissions and arguments. Two users
  never share an answer.
- Nothing is kept. A request that comes after the run computes again. This is not
  a cache.
- One error is told to all who wait. A client that leaves does not stop the
  others; when the last one leaves, the handler is cancelled.
- An answer can be as old as the start of the run that a request joined. A write
  of this worker ends that: a read that comes after it starts a new run. Writes
  of other workers, and of background work, do not.
- Every client is checked for token, permission and limits by itself.
- Refused at the start, because one answer would be wrong for someone: a route
  with a rule, with `ClientAddress`, or with a guard or an around.
