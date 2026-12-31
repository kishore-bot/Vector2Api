# Call an API

Install the HTTP wheel with `vector2 install http`. Configure a profile in `vector.toml`.

```toml
[modules]
use = ["http"]

[http.rates]
base = "https://api.example.org/v1"
timeout_ms = 10000
max_response_bytes = 1048576
max_inflight = 16
max_redirects = 3
retries = 0
allow_private_hosts = []
```

The example shows the default limits. Store an optional bearer token with
`vector2 secrets set http.rates.bearer --flavor dev`. Never put it in the URL.

```python
from dataclasses import dataclass
from vector2 import provider, query, unit
from vector2.http import Http

@dataclass
class Rates:
    currency: str
    units: int

@provider
class RatesApi(Http):
    entry = "rates"

@unit
class Prices:
    rates: RatesApi

    @query(allow="rates.read")
    async def latest(self) -> Rates:
        return await self.rates.get("/latest", answer=Rates)
```

This reads `/v1/latest`. The answer is any typed class, also with lists and other
classes inside. Fields that the class does not have are skipped. A missing or
wrong field and an exhausted limit raise `Unavailable`.

When the service does not say yes, `Refused` is raised, with its status:

```python
try:
    return await self.rates.get(f"/coins/{number}", answer=Coin)
except Refused as error:          # from vector2.http import Http, Refused
    if error.answered == 404:
        raise NotFound("this coin does not exist") from None
    raise
```

Not caught, it is a 503 for your client. What the service wrote is never kept.
A path with `..` in it is refused, also written with `%2e`, `%2f` or `\`, so a value
of a user cannot leave the base.

For a write, use `await self.rates.request("POST", "/refresh", body=data,
answer=Rates, idempotency_key=operation_id)`. `body` is a class or JSON bytes, the key a stable
identifier accepted by the upstream. GET, OPTIONS and QUERY can retry without
a key. POST, PUT, PATCH and DELETE require one to repeat a send.

One deadline covers all attempts and redirects. Limits apply per profile per
worker. Excess simultaneous calls fail immediately. Only name trusted hosts
in `allow_private_hosts`. This permits private addresses for those exact names.
Plain HTTP requires an allowed loopback host without a bearer token.
Changing origin drops credentials, the key and access to private addresses.
The caller's inbound token is never forwarded.
