"""The perf app for vector2-server: only the declared page, so no route needs Python.
bench.py copies it into a work folder as app.py and runs `vector build --native` there.

GET /bench/page   a page of 20 rows, answered in Rust
"""

from vector2 import App, Model, key, query, unit

SIZE = 20


class Item(Model):
    id: int = key()
    name: str
    price: int


@unit(path="/bench")
class Bench:
    page = query(Item, path="/page", public=True).newest().page(SIZE)


app = App(Bench)
