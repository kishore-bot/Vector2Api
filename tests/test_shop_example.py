"""The shop example in `examples/shop` runs as a user would run it: two
tenants, declared routes, a Python command that calls Stock's contract,
and PostgreSQL behind it."""

import importlib.util
import json
import sys
from pathlib import Path

import pytest

from vector2 import App
from vector2.config.settings import Config
from vector2.data.db import open_db

SHOP = Path(__file__).parent.parent / "examples" / "shop"


@pytest.fixture
def shop():
    """The example's app module. Its `features` package is removed afterwards,
    so other tests can use the name."""
    sys.path.insert(0, str(SHOP))
    try:
        spec = importlib.util.spec_from_file_location("shop_app", SHOP / "app.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        yield module
    finally:
        sys.path.remove(str(SHOP))
        sys.modules.pop("shop_app", None)
        for name in [name for name in sys.modules if name == "features" or name.startswith("features.")]:
            del sys.modules[name]


async def test_the_shop(shop, database, tls) -> None:
    from features.orders.models import Order

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Order)
    app = App(shop.Orders, shop.Stock, tokens=shop.TOKENS, config={"database": database})

    async with app.serve(**tls.files) as server:
        port = server.port

        async def call(method, path, body=None, token="ana-token"):
            options = ["-X", method, "-w", "\n%{http_code}"]
            if body is not None:
                options += ["-H", "content-type: application/json", "-d", json.dumps(body)]
            process = await tls.start(port, path, *options, token=token)
            out, _ = await process.communicate()
            text, status = out.decode().rsplit("\n", 1)
            return int(status), (json.loads(text) if text else None)

        pen = {"product": "pen", "quantity": 20}
        status, first = await call("POST", "/orders/place", {"product": "pen", "quantity": 2})
        assert status == 200, first
        assert (first["tenant_id"], first["state"]) == ("acme", "placed")
        assert (await call("POST", "/orders/place", pen))[0] == 200
        assert (await call("POST", "/orders/place", pen))[0] == 200
        # Stock has 50 pens: 2 + 20 + 20 are taken, so 20 more is refused.
        status, refused = await call("POST", "/orders/place", pen)
        assert (status, refused["error"]["code"]) == (409, "E_CONFLICT")
        status, _ = await call("POST", "/orders/place", {"product": "pen", "quantity": 21})
        assert status == 400

        # The native list shows the placed orders of one tenant, newest first.
        status, page = await call("GET", "/orders/recent")
        assert status == 200 and len(page["rows"]) == 3
        assert all(row["tenant_id"] == "acme" for row in page["rows"])
        assert (await call("GET", "/orders/recent", token="ben-token")) == (200, {"rows": [], "next_cursor": None})

        path = f"/orders/{first['id']}"
        assert await call("GET", path) == (200, first)
        assert (await call("GET", path, token="ben-token"))[0] == 404
        assert (await call("GET", path, token=None))[0] == 401

        # A draft is made without stock, is not in the list, and can be changed.
        status, draft = await call("POST", "/orders", {"product": "tea", "quantity": 3})
        assert (status, draft["state"]) == (200, "draft")
        status, edited = await call("PATCH", f"/orders/{draft['id']}/draft", {"quantity": 4})
        assert (status, edited["product"], edited["quantity"]) == (200, "tea", 4)
        assert (await call("PATCH", f"/orders/{draft['id']}/draft", {"quantity": 0}))[0] == 400
        assert (await call("PATCH", f"/orders/{draft['id']}/draft", {}, token="ben-token"))[0] == 404
        assert (await call("PATCH", f"/orders/{draft['id']}", {"state": "paid"}))[1]["state"] == "paid"
        assert (await call("PATCH", f"/orders/{draft['id']}/draft", {"quantity": 5}))[0] == 409
        # Only drafts can be deleted: a placed order stays.
        assert (await call("DELETE", path))[0] == 404
        assert (await call("GET", path))[0] == 200
        # A draft that is still a draft can go.
        _, spare = await call("POST", "/orders", {"product": "tea", "quantity": 1})
        assert (await call("DELETE", f"/orders/{spare['id']}"))[0] == 200
        assert (await call("GET", f"/orders/{spare['id']}"))[0] == 404
