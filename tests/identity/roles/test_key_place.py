"""Which path value is the key of the row that a rule asks about. No database."""

import pytest
from vector2.errors import StartupError
from vector2.roles._plan import _key_place


class Order:
    pass


class OrderRule:
    pass


class ShopCategory:
    pass


def place(model: type, names: list[str], address: str) -> int:
    return _key_place("Unit.method", "orders:read", OrderRule, model, [(name, int) for name in names], address)


@pytest.mark.parametrize("address", ["/orders/{id}", "/order/{id}/refund", "/v2/shops/{shop_id}/orders/{id}"])
def test_id_is_the_row_when_the_address_names_the_model(address):
    names = ["shop_id", "id"] if "shop_id" in address else ["id"]
    assert place(Order, names, address) == len(names) - 1


@pytest.mark.parametrize("address", ["/customers/{id}", "/{id}", "/customers/{id}/orders", "/preorders/{id}"])
def test_id_of_something_else_stops_the_app(address):
    with pytest.raises(StartupError, match="order_id"):
        place(Order, ["id"], address)


def test_a_named_key_works_under_every_address():
    assert place(Order, ["order_id"], "/customers/{order_id}") == 0
    assert place(ShopCategory, ["id"], "/shop-categories/{id}") == 0
