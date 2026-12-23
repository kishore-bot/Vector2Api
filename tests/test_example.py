"""The example in `examples/` runs as a user would run it."""

import asyncio
import json
import runpy
from pathlib import Path
from vector2.core.osfs import selector_loop_factory

EXAMPLE = Path(__file__).parent.parent / "examples" / "orders.py"


def test_the_order_service(tls):
    app = runpy.run_path(str(EXAMPLE))["app"]

    async def main():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:

            async def call(method, path="/orders", body=None, token="demo"):
                options = ["-X", method, "-w", "\n%{http_code}"]
                if body is not None:
                    options += ["-H", "content-type: application/json", "-d", json.dumps(body)]
                curl = await tls.start(server.port, path, *options, token=token)
                out, _ = await curl.communicate()
                text, _, status = out.decode().rpartition("\n")
                return int(status), json.loads(text)

            def order(customer, price="2.50"):
                lines = [{"product": "tea", "quantity": 3, "price": price}]
                return {"customer": customer, "lines": lines}

            _, first = await call("POST", body=order("Ana"))
            status, second = await call("POST", body=order("Ben", "0.10"))
            assert status == 200
            assert (first["total"], second["total"]) == ("7.50", "0.30")
            assert (first["status"], first["note"]) == ("open", None)

            path = f"/orders/{first['id']}"
            assert await call("GET", path) == (200, first)
            status, cancelled = await call("POST", f"{path}/cancel")
            assert (status, cancelled) == (200, first | {"status": "cancelled"})
            status, error = await call("POST", f"{path}/cancel")
            assert (status, error["error"]["code"]) == (409, "E_CONFLICT")

            assert await call("GET") == (200, [second, cancelled])
            assert await call("GET", "/orders?status=open") == (200, [second])
            assert await call("GET", "/orders?limit=1") == (200, [second])

            # The other tenant sees and changes nothing.
            assert await call("GET", token="other") == (200, [])
            assert (await call("GET", path, token="other"))[0] == 404
            assert (await call("POST", f"{path}/cancel", token="other"))[0] == 404

            for price in ("-1", "1000001"):
                status, error = await call("POST", body=order("Cy", price))
                assert (status, error["error"]["code"]) == (400, "E_VALIDATION")
            assert len((await call("GET"))[1]) == 2

    asyncio.run(main(), loop_factory=selector_loop_factory())
