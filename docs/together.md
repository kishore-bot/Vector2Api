# together

`together` runs several reads at the same time and gives their results in the
order written. The editor knows the type of each one.

```python
from typing import Protocol

from vector2 import App, Feature, contract, query, service, together, unit


@contract
class Stock(Protocol):
    @query
    async def left(self, item: int) -> int: ...


@service
class StockService(Stock):
    async def left(self, item: int) -> int:
        return item * 2


@unit
class Items:
    stock: Stock

    @query(public=True)
    async def both(self) -> list[int]:
        first, second = await together(self.stock.left(1), self.stock.left(2), seconds=2)
        return [first, second]


app = App(Feature(StockService, name="stock"), Feature(Items, name="items"))
```

```http
GET /items/both -> 200 [2,4]
```

- The first error cancels the others and is raised as it is, so `NotFound` stays
  a 404.
- `seconds` is one time limit for all, inside the deadline of the request. Over
  it: `DeadlineExceeded`.
- It takes `@query` calls of contracts and `@db` reads.
- A `@command` of a contract is refused: it has a transaction of its own, which
  would stay when another call fails. Await it alone.
- In a `@command`, the `@db` calls of one database run one after the other in its
  one transaction. Do not write with `@db` inside `together`.

## scope: reads that need each other

When one read needs the result of another, use `scope`. What is started runs side by
side with the block:

```python
from vector2 import scope

async with scope(seconds=5) as reads:
    user = reads.start(self.users.one(id))
    news = reads.start(self.news.latest())
    orders = reads.start(self.orders.of(await user))
return Page(user.result(), news.result(), orders.result())
```

- `await user` waits inside the block. After the block all are done: `.result()`.
- Nothing goes on after the block. The first error, of a read or of the block itself,
  cancels the others and is raised as it is.
- `seconds` is one time limit for the whole block. Over it: `DeadlineExceeded`.
- What is started only reads, as in `together`. A write stands in the block, with
  `await`.
