# Limits for each caller: `rate=`

```python
from vector2 import App, Rate, command, query, unit


@unit(path="/mail")
class Mail:
    @command(path="/send", public=True, rate=Rate(2, per="minute"))
    def send(self) -> str:
        return "sent"

    @query(path="/state", public=True)
    def state(self) -> str:
        return "ok"


app = App(Mail)
```

```http
POST /mail/send -> 200 "sent"
POST /mail/send -> 200 "sent"
POST /mail/send -> 429
GET /mail/state -> 200 "ok"
```

- Each caller has an allowance of its own for each route. Without a caller, on a
  public route, the address counts. Behind a proxy say which addresses are your
  proxies ([settings.md](settings.md)), or all visitors share one allowance.
- `per=` is `"second"`, `"minute"` (the default) or `"hour"`. The window begins with
  the first request.
- The refusal is `429 E_RATE_LIMIT` with the header `Retry-After`. Your code does not
  run for it.
- The counters are in the memory of one machine, shared by its workers. With
  `[limits] rates = "redis"` all machines count one allowance
  ([cache.md](cache.md#request-limits-for-all-machines)).

**Where to use it:** public routes that cost something: sign-up, a form that sends
mail, a question to a model. `vector2 check` warns when such a route has none.

**Where not:** it is no protection against somebody with many addresses, and no
way to keep a busy app alive. For that the server has limits of its own
(`[limits]` in [settings.md](settings.md)): connections, requests at once, the time
of a request.
