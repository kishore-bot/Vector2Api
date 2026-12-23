"""The perf app on the Python host. bench.py copies it into a work folder as app.py,
next to the vector.toml it writes (port, certificate, database), and serves it there.

GET /bench/hello  plain JSON from a Python handler
GET /bench/items  a page of 20 rows, read by a Python handler (as FastAPI does it)
GET /bench/page   the same page, declared: the engine answers it in Rust
"""

import base64
from dataclasses import dataclass

from vector2 import App, Db, Model, key, query, unit

SIZE = 20


class Item(Model):
    id: int = key()
    name: str
    price: int


@dataclass
class Hello:
    message: str


@dataclass
class Row:
    id: int
    name: str
    price: int


@dataclass
class Page:
    rows: list[Row]
    next_cursor: str | None


def cursor(id: int) -> str:
    """The cursor text of a page that ends at `id`, as the engine writes it."""
    return base64.urlsafe_b64encode(f"{len(str(id))}:{id}".encode()).decode().rstrip("=")


@unit(path="/bench")
class Bench:
    db: Db

    page = query(Item, path="/page", public=True).newest().page(SIZE)

    @query(path="/hello", public=True)
    async def hello(self) -> Hello:
        return Hello("Hello, World!")

    @query(path="/items", public=True)
    async def items(self) -> Page:
        rows = await self.db.all(query(Item).newest().limit(SIZE + 1))
        shown = [Row(row.id, row.name, row.price) for row in rows[:SIZE]]
        return Page(shown, cursor(shown[-1].id) if len(rows) > SIZE else None)


app = App(Bench)
