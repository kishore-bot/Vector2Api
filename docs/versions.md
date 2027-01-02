# Versions of your API: `@versioned`

Apps on phones and programs of customers keep calling what they know. When an answer
must change so that they would break, give the new form a version of its own and let
the old one live on for a while.

```python
from dataclasses import dataclass
from datetime import date

from vector2 import App, query, unit, versioned


@dataclass
class PriceOld:
    price: float


@dataclass
class Price:
    cents: int
    currency: str


@versioned(1, deprecated=date(2026, 6, 1), sunset=date(2099, 1, 1))
@unit(path="/prices")
class PricesV1:
    @query(path="/tea", public=True)
    def tea(self) -> PriceOld:
        return PriceOld(4.5)


@versioned(2)
@unit(path="/prices")
class Prices:
    @query(path="/tea", public=True)
    def tea(self) -> Price:
        return Price(450, "EUR")


app = App(PricesV1, Prices)
```

```http
GET /v1/prices/tea -> 200 {"price": 4.5}
GET /v2/prices/tea -> 200 {"cents": 450, "currency": "EUR"}
GET /prices/tea -> 404
```

- The number comes first in the path: `/v1/...`, `/v2/...`. One class for each
  version; both may ask for the same services, so the rules of your business stand in
  one place.
- `deprecated=` is the day from which the version counts as old. Its answers then
  carry the header `Deprecation`, which client programs can look for.
- `sunset=` is the day it ends, at midnight UTC, and the header `Sunset` says it before. From
  then on it answers `410 E_RETIRED`, and your code does not run. It needs `deprecated=`
  and must be later.
- A date that is not one, two versions on one class or a path that starts with `/v1`
  itself stop the start.

**Not every change needs a version.** A new field in an answer, a new route and a new
value with a default in the input break nobody. A field that goes, gets another type
or another meaning does.
