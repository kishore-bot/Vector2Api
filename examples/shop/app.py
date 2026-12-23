"""Shop: a small order service with two tenants. Read README.md first.

    vector dev        # serves on https://localhost:8443 (needs PostgreSQL)
"""

from vector2 import App, Caller

from features.orders.unit import Orders
from features.stock.unit import Stock

PERMISSIONS = ("shop.read", "shop.write")

# vector: ignore[SEC002] because These are public credentials for a local development example.
TOKENS = {
    "ana-token": Caller("acme", "ana", PERMISSIONS),
    "ben-token": Caller("globex", "ben", PERMISSIONS),
}

app = App(Orders, Stock, tokens=TOKENS)
