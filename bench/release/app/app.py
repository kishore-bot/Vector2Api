"""The training app: a shop with orders, and drafts that stay on the server's disk."""

from vector2 import App

from features.drafts import drafts
from features.orders import orders

app = App(orders, drafts)
