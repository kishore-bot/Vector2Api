"""Event declarations in app inspection and offline project tools."""

import json
import sys

import pytest

from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.guard.policy import Policy
from vector2.cli.dashboard_data import Dashboard, graph
from vector2.devtools.guard.guard import Guard
from vector2.devtools.guard.task import check_task


_SOURCE = '''\
from vector2 import App, event as durable, listen as receive, unit
from shop.contract import OrderPlaced as Placed

@unit
class Orders:
    publishes = (Placed,)

@unit
class Receipts:
    @receive(Placed, retries=2)
    async def send(self, placed: Placed) -> None:
        raise RuntimeError("sample payload stays out of inspection")

app = App(Orders, Receipts)
'''


@pytest.fixture
def project(tmp_path):
    shop = tmp_path / "shop"
    shop.mkdir()
    (shop / "contract.py").write_text(
        'from vector2 import event\n\n@event\nclass OrderPlaced:\n    order_id: int\n', encoding="utf-8",
    )
    (tmp_path / "app.py").write_text(_SOURCE, encoding="utf-8")
    return tmp_path


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_static_project_guard_and_dashboard_show_event_declarations(project):
    result = mcp_project.invoke(project, "project_map", {})
    assert result["events"] == [
        {"unit": "Orders", "kind": "publishes", "event": "OrderPlaced"},
        {"unit": "Receipts", "kind": "listens", "event": "OrderPlaced", "listener": "send"},
    ]
    assert result["schemas"] == [{
        "name": "OrderPlaced", "kind": "event",
        "fields": [{"name": "order_id", "type": "int", "has_default": False}],
    }]
    assert result["contracts"][0]["publishes"] == ["OrderPlaced"]
    assert result["units"][1]["listeners"][0]["qualified_name"] == "Receipts.send"
    assert not result["units"][1]["operations"]
    assert "sample payload" not in json.dumps(result)
    assert check_task(project) == []
    report = Guard(project, Policy()).check("live")
    assert report["decision"] == "ALLOW"
    assert report["event_declarations"] == result["events"]
    assert graph(project, "deps") == ["Orders publishes OrderPlaced", "Receipts.send listens to OrderPlaced"]
    assert "Receipts.send" not in "\n".join(graph(project, "routes"))
    assert json.loads(Dashboard(project).frame())["deps"] == graph(project, "deps")


@pytest.mark.parametrize("original,invalid", [
    ("async def send", "def send"),
    ("placed: Placed", "placed"),
    ("-> None", "-> int"),
    ("retries=2", "priority=2"),
    ("publishes = (Placed,)", "publishes = [Placed]"),
])
def test_guard_rejects_malformed_listener_or_publish_declaration(project, original, invalid):
    (project / "app.py").write_text(_SOURCE.replace(original, invalid), encoding="utf-8")
    assert "G211" in check_task(project)


def test_explain_and_docs_expose_listener_without_http_route(database):
    from vector2 import App, event, listen, unit
    from vector2.api.docs import render
    from vector2.api.explain import explain

    @event
    class OrderPlaced:
        order_id: int

    @unit
    class Orders:
        publishes = (OrderPlaced,)

    @unit
    class Receipts:
        @listen(OrderPlaced, retries=2)
        async def send(self, placed: OrderPlaced) -> None:
            self.last = placed

    app = App(Orders, Receipts, config={"database": database})
    assert app._operations == []
    assert "Orders publishes OrderPlaced" in explain(app)
    assert "Receipts.send listens to OrderPlaced" in explain(app)
    markdown = render(app)
    assert "### OrderPlaced" in markdown
    assert "Published by `Orders`." in markdown
    assert "`Receipts.send`" in markdown
    assert ".later(" not in markdown

    from vector2.devtools.checks.check import check_unit

    assert any("Receipts.send stores request data" in str(finding) for finding in check_unit(Receipts))
