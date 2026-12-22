"""Run with vector test examples/test_orders_scenario.py."""

import pytest
from orders import app

from vector2.testing import TestApp, expect, scenario


@pytest.mark.integration
@scenario
async def ordering_a_product():
    async with TestApp(app) as client:
        response = await client.call("Orders.create", token="demo", data={
            "customer": "Example",
            "lines": [{"product": "Keyboard", "quantity": 2, "price": "25.00"}],
        })
        expect(response).success()
        order = response.json
        expect(await client.call("Orders.one", {"id": order["id"]}, token="demo")).success().equals(order)
        expect(await client.call("Orders.one", {"id": order["id"]}, token="other")).failure(404, "E_NOT_FOUND")
        expect(await client.call("Orders.one", {"id": order["id"]})).failure(401, "E_UNAUTHORIZED")
