"""`vector explain <app> <operation>`: text and --json, middleware and rule sets
shown, and mcp=False kept out of the MCP tools."""

import json

import pytest

from vector2.api.explain import operation_info
from vector2.api.load import load_app
from vector2.cli.main import main
from vector2.devtools.mcp.operations import AppTools
from vector2.core.errors import CliError

SHOP = '''\
from vector2 import after, before, command, query, rules, unit, App

Tx = rules(public=True, isolation="serializable")


async def audit(call):
    pass


async def record(call, outcome):
    pass


@unit
class Shop:
    @query(public=True)
    def recent(self) -> list[str]:
        return []

    @command(Tx)
    async def place(self) -> None:
        pass

    @query(public=True, mcp=False)
    def hidden(self) -> str:
        return "secret"

    @after(record)
    @query(public=True)
    def watched(self) -> None:
        pass


app = App(Shop, middleware=[before(audit)])
'''


@pytest.fixture
def shop(tmp_path):
    path = tmp_path / "shop.py"
    path.write_text(SHOP, encoding="utf-8")
    return str(path)


def test_json_for_one_operation_shows_rules_transaction_middleware_and_access(shop, capsys):
    assert main(["explain", shop, "Shop.place", "--json"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["name"] == "Shop.place"
    assert info["method"] == "POST"
    assert info["path"] == "/shop/place"
    assert info["access"] == "public"
    assert info["rules"] == {
        "public": {"value": True, "from": "rule set"},
        "isolation": {"value": "serializable", "from": "rule set"},
    }
    assert info["transaction"] == "serializable"
    assert info["middleware"] == ["before audit"]
    assert info["mcp"] is True


def test_middleware_on_a_single_operation_is_listed_after_the_global_one(shop, capsys):
    assert main(["explain", shop, "Shop.watched", "--json"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["middleware"] == ["before audit", "after record"]
    assert info["transaction"] is None


def test_text_output_for_one_operation_marks_mcp_off(shop, capsys):
    assert main(["explain", shop, "Shop.hidden"]) == 0
    out = capsys.readouterr().out
    assert out.splitlines()[0] == "Shop.hidden"
    assert "GET /shop/hidden" in out
    assert "off (mcp=False)" in out
    assert "middleware" in out


def test_unknown_operation_is_a_clear_error(shop, capsys):
    assert main(["explain", shop, "Shop.nope"]) == 1
    err = capsys.readouterr().err
    assert "No operation named Shop.nope" in err
    assert "Shop.recent" in err


def test_json_without_an_operation_prints_the_whole_app(shop, capsys):
    assert main(["explain", shop, "--json"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["version"] == 1
    assert "Shop" in [unit["name"] for unit in info["units"]]
    assert "Shop.place" in [operation["name"] for operation in info["operations"]]


def test_whole_app_explain_still_prints_the_app(shop, capsys):
    assert main(["explain", shop]) == 0
    assert capsys.readouterr().out.startswith("1 unit, 4 routes")


def test_operation_info_for_a_name_that_is_not_there_raises(shop):
    app = load_app(shop)
    with pytest.raises(CliError, match="No operation named"):
        operation_info(app, "Shop.missing")


def test_mcp_false_operation_cannot_be_chosen_as_an_mcp_tool(shop):
    app = load_app(shop)
    with pytest.raises(CliError, match="mcp=False"):
        AppTools(app, ["Shop.hidden"], url="https://127.0.0.1:8443", ca=None, token=None, level="write")


def test_mcp_visible_operation_can_still_be_chosen(shop):
    app = load_app(shop)
    tools = AppTools(app, ["Shop.recent"], url="https://127.0.0.1:8443", ca=None, token=None, level="execute")
    assert [tool["name"] for tool in tools.tools] == ["app.Shop.recent"]
