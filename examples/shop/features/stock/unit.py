"""Stock: how many of each product are left. Other units call `reserve` only."""

from vector2 import Conflict, contract, unit


@unit
class Stock:
    def __init__(self):
        self.left = {"pen": 50, "tea": 20}  # in memory: it starts again after a restart

    @contract  # other units may call this. It has no route of its own.
    async def reserve(self, product: str, quantity: int) -> None:
        left = self.left.get(product, 0)
        if left < quantity:
            raise Conflict(f"only {left} {product} left")
        self.left[product] = left - quantity
