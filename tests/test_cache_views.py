"""Cache declarations and value-free counters through operator tools."""

import json
import sys

import pytest
from conftest import until

from vector2 import App, cached, query, unit
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.cli.dashboard_data import Dashboard, graph
from vector2.devtools.guard.guard import Guard, Policy
from vector2.devtools.guard.task import _contracts
from vector2.devtools.mcp.project import inspect_project, invoke
from vector2.runtime.pulse_store import read_live


@unit
class Products:
    @query(public=True)
    @cached(ttl="2s", tags=("products",), share="public")
    async def price(self, label: str) -> str:
        return f"private-result-{label}"


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_runtime_and_static_tools_show_only_cache_declarations(tmp_path):
    app = App(Products, config={})
    for view in (render(app), explain(app)):
        assert "Products.price" in view and "2s" in view and "products" in view
        assert "private-result-" not in view

    (tmp_path / "app.py").write_text(
        "from vector2 import App, cached as remember, unit\n"
        "@unit\nclass Products:\n"
        "    @remember(ttl='2s', tags=('products',))\n"
        "    async def price(self, label: str = 'private-default') -> str:\n"
        "        return 'private-result'\n"
        "app = App(Products)\n",
        encoding="utf-8",
    )
    declaration = {"name": "Products.price", "ttl_seconds": 2.0, "tags": ["products"]}
    project = inspect_project(tmp_path)
    assert project["cached_methods"] == [declaration]
    assert invoke(tmp_path, "explain_contract", {"contract": "Products.price"})["cache"] == declaration
    assert invoke(tmp_path, "inspect_unit", {"unit": "Products"})["cached_methods"] == [declaration]
    assert "Products.price  cached  TTL 2s  tags products" in graph(tmp_path, "deps")
    codes = set()
    _contracts(tmp_path, codes)
    assert not codes
    report = Guard(tmp_path, Policy()).check("live")
    assert report["cache_declarations"] == [declaration]
    assert "private-" not in json.dumps([project, report])


def test_guard_rejects_invalid_cache_declaration(tmp_path):
    (tmp_path / "app.py").write_text(
        "from vector2 import App, cached, unit\n"
        "@unit\nclass Products:\n"
        "    @cached(ttl='2s', unsupported=True)\n"
        "    def price(self, label: str) -> str: ...\n"
        "app = App(Products)\n",
        encoding="utf-8",
    )
    codes = set()
    _contracts(tmp_path, codes)
    assert "G211" in codes


async def test_pulse_and_dashboard_report_only_cache_counters(tmp_path, tls):
    config = tmp_path / "vector.toml"
    config.write_text("[pulse]\nenabled = true\nsample_every = 1\n", encoding="utf-8")
    app = App(Products, config=config)
    async with app.serve(**tls.files) as server:
        for _ in range(2):
            assert (await tls.get(server.port, "/products/price?label=private-query")).status == 200
        await until(lambda: len(server.pulse_snapshot()["records"]) == 2)
        snapshot = server.pulse_snapshot()
        assert snapshot["cached_methods"] == [{"name": "Products.price", "ttl_seconds": 2.0, "tags": ["products"]}]
        assert snapshot["cache"]["hits"] == snapshot["cache"]["misses"] == 1
        assert snapshot["cache"]["bytes"] > 0
        assert all("cache" in {span["kind"] for span in record["spans"]} for record in snapshot["records"])
        await until(lambda: any(row.get("cache", {}).get("hits") == 1 for row in read_live(tmp_path)))
        frame = Dashboard(tmp_path).frame()
        assert "Cache  hits 1  misses 1  shared waits 0  evictions 0  bytes" in frame
        assert "private-" not in json.dumps(snapshot) + frame
    assert server.pulse_snapshot()["cache"]["hits"] == 1
