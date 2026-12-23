"""The orders table. Every read and write sees one tenant."""

from typing import Literal

from vector2 import Model, key


class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str  # filled from the caller, never from the body
    product: str
    quantity: int
    state: Literal["draft", "placed", "paid"] = "draft"
