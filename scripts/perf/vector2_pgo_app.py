"""Native page and row operations for the standalone server PGO workload."""

from vector2 import App, query, unit
from vector2_native_app import Bench, Item


@unit(path="/bench/items")
class Rows:
    one = query(Item, public=True).get()
    create = query(Item, public=True).create(Item.name, Item.price)
    change = query(Item, public=True).update(Item.price)
    remove = query(Item, public=True).delete()


app = App(Bench, Rows)
