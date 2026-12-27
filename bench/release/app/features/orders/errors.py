from vector2 import NotFound


class OrderNotFound(NotFound):
    """There is no order with this id."""

    code = "E_ORDER_NOT_FOUND"
