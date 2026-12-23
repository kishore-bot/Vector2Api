"""The example in README.md runs as written: native list, contracts between
units, a write with a tenant, and a scope with two tasks."""

import importlib.util
import json
import re
import sys
from pathlib import Path

import pytest

from vector2 import App, Caller
from vector2.config.settings import Config
from vector2.data.db import open_db

README = Path(__file__).parent.parent / "README.md"
MARK = "<!-- tested: tests/test_readme.py runs the next python block -->"

TOKENS = {
    "blue": Caller("blue", permissions=("orders.read", "orders.create")),
    "green": Caller("green", permissions=("orders.read",)),
}


@pytest.fixture(scope="module")
def example(tmp_path_factory):
    """The README block, loaded as a module of its own."""
    text = README.read_text(encoding="utf-8")
    assert MARK in text, "README.md lost its tested example"
    code = re.search(r"```python\n(.*?)```", text.split(MARK, 1)[1], re.S).group(1)
    path = tmp_path_factory.mktemp("readme") / "readme_example.py"
    path.write_text(code, encoding="utf-8")
    spec = importlib.util.spec_from_file_location("readme_example", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    try:
        spec.loader.exec_module(module)
        yield module
    finally:
        sys.modules.pop(spec.name, None)


def app_of(example, **config):
    return App(example.Orders, example.Stock, example.Mail, config=config, tokens=TOKENS)


def test_only_the_list_needs_no_python(example) -> None:
    app = app_of(example, database={"name": "a", "user": "b"})
    assert {o.name for o in app._operations if o.native} == {"Orders.recent"}
    # Contracts get no route of their own.
    assert not [o for o in app._operations if o.name.startswith(("Stock.", "Mail."))]


async def test_the_example_runs(example, database, tls) -> None:
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(example.Order)
    app = app_of(example, database=database)
    async with app.serve(**tls.files) as server:
        port = server.port

        async def create(token, **body):
            process = await tls.start(
                port, "/orders/create",
                *("-H", "content-type: application/json", "-d", json.dumps(body), "-w", "\n%{http_code}"),
                token=token,
            )
            out, _ = await process.communicate()
            text, status = out.decode().rsplit("\n", 1)
            return int(status), json.loads(text)

        status, made = await create("blue", product="pen", quantity=2)
        assert status == 200, made
        assert (made["tenant_id"], made["product"], made["quantity"], made["state"]) == ("blue", "pen", 2, "open")

        # Stock is guarded by its contract: 5 pens, 2 taken, 4 more is too many.
        status, refused = await create("blue", product="pen", quantity=4)
        assert (status, refused["error"]["code"]) == (409, "E_CONFLICT")
        assert (await create("green", product="pen", quantity=1))[0] == 403

        mine = await tls.get(port, "/orders/recent", token="blue")
        assert mine.status == 200 and [row["id"] for row in mine.json["rows"]] == [made["id"]]
        # Another tenant sees none of it, on the native list and in Python.
        assert (await tls.get(port, "/orders/recent", token="green")).json == {"rows": [], "next_cursor": None}
        assert (await tls.get(port, f"/orders/{made['id']}/summary", token="green")).status == 404
        assert (await tls.get(port, "/orders/recent")).status == 401

        summary = await tls.get(port, f"/orders/{made['id']}/summary", token="blue")
        assert summary.json == {"product": "pen", "mails": [f"order {made['id']} received"]}
