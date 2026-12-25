"""Static MCP inspection of generated apps and bounded project trees."""

import json
from pathlib import Path

import pytest
from conftest import SYMLINKS

from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.scaffold.new import new_project


def test_generated_project(tmp_path):
    new_project("shop", tmp_path)
    root = tmp_path / "shop"
    project = mcp_project.inspect_project(root)
    (hello,) = project["units"]
    assert mcp_project.invoke(root, "project_map", {}) == project
    assert mcp_project.invoke(root, "explain", {}) == project
    assert mcp_project.invoke(root, "inspect_unit", {"unit": "Hello"}) == hello
    assert mcp_project.invoke(root, "explain", {"unit": "Hello"}) == hello
    (greet,) = hello["operations"]
    assert greet["qualified_name"] == "Hello.greet"
    assert greet["returns"] == "Greeting"
    assert greet["parameters"] == [{"name": "name", "type": "str", "required": False}]
    assert project["schemas"] == [{"name": "Greeting", "kind": "dataclass",
                                   "fields": [{"name": "text", "type": "str", "has_default": False}]}]
    assert project["docs"] == [{"name": "Hello", "operations": ["Hello.greet"]}]
    assert "world" not in json.dumps(project)


def test_orders(tmp_path):
    source = Path(__file__).resolve().parents[1] / "examples" / "orders.py"
    (tmp_path / "app.py").write_bytes(source.read_bytes())
    project = mcp_project.inspect_project(tmp_path)
    (orders,) = project["units"]
    assert orders["name"] == "Orders"
    assert [op["name"] for op in orders["operations"]] == ["recent", "one", "create", "cancel"]
    assert {schema["name"] for schema in project["schemas"]} == {"Line", "NewOrder", "Order"}
    assert orders["operations"][0]["parameters"][-1]["type"] == "int"
    assert "orders:read" not in json.dumps(project)


def test_aliases_pages_contracts_and_cycles(tmp_path):
    (tmp_path / "app.py").write_text('''\
from vector2 import contract as shares, query as find, unit as component
from vector2 import Model, Range
from typing import Annotated
import vector2 as v

raise RuntimeError("must never execute")

class Item(Model):
    name: str

@component(path="/private_route")
class Stock:
    orders: Orders
    recent = find(Item).newest().page(20)
    _private = find(Item).newest().page(20)

    @shares
    async def reserve(self, count: Annotated[int, Range(1, 9)]) -> bool:
        """private docstring"""

@v.unit
class Orders:
    stock: Stock

    @v.stream()
    async def changes(self) -> list[Item]:
        pass
''', encoding="utf-8")
    project = mcp_project.inspect_project(tmp_path)
    orders, stock = project["units"]
    assert orders["operations"][0]["kind"] == "stream"
    assert stock["operations"] == [{"name": "recent", "qualified_name": "Stock.recent",
                                    "kind": "page", "model": "Item"}]
    assert project["schemas"][0]["kind"] == "model"
    reserve = mcp_project.invoke(tmp_path, "explain_contract", {"contract": "Stock.reserve"})
    assert reserve["parameters"] == [{"name": "count", "type": "int", "required": True}]
    assert reserve["returns"] == "bool"
    assert mcp_project.invoke(tmp_path, "explain_contract", {"contract": "Stock"})["members"] == [reserve]
    architecture = mcp_project.invoke(tmp_path, "check_architecture", {})
    assert architecture["issues"][0]["code"] == "dependency_cycle"
    assert set(architecture["issues"][0]["units"]) == {"Orders", "Stock"}
    assert not architecture["ok"]
    result = json.dumps(project)
    for secret in ("private docstring", "private_route", "must never execute", str(tmp_path)):
        assert secret not in result


@SYMLINKS
def test_bounds_and_scan_redaction(tmp_path, monkeypatch):
    root = tmp_path / "project"
    root.mkdir()
    for name in (".private", "node_modules", "vendor"):
        folder = root / name
        folder.mkdir()
        (folder / "app.py").write_text("from vector2 import unit\n@unit\nclass Ignored: pass\n")
    outside = tmp_path / "outside.py"
    outside.write_text("from vector2 import unit\n@unit\nclass Outside: pass\n")
    (root / "linked.py").symlink_to(outside)
    (root / "linked_directory").symlink_to(tmp_path, target_is_directory=True)
    (root / "hardlinked.py").hardlink_to(outside)
    (root / "source_fixture.py").write_text('password = "do-not-copy-value"\n')
    (root / "vector.toml").write_text('[database]\npassword = "do-not-copy-config"\n')
    monkeypatch.setattr(mcp_project, "_MAX_FILE_BYTES", 128)
    (root / "large.py").write_text("#" * 129)

    project = mcp_project.inspect_project(root)
    assert project["units"] == []
    assert project["architecture"]["skipped"] == 4
    scanned = mcp_project.invoke(root, "security_scan", {})
    assert not scanned["complete"]
    assert [finding["code"] for finding in scanned["findings"]] == ["SEC002", "SEC002"]
    wire = json.dumps(scanned)
    for private in ("source_fixture.py", "do-not-copy-value", "do-not-copy-config", str(root)):
        assert private not in wire


@pytest.mark.parametrize(("name", "args"), [
    ("unknown", {}), ("project_map", {"extra": "anything"}), ("inspect_unit", {}),
    ("explain_contract", {"contract": []}), ("explain", {"unit": "../outside"}),
    ("inspect_unit", {"unit": "Missing"}), ("security_scan", []),
])
def test_invalid_tool_arguments(tmp_path, name, args):
    with pytest.raises(ValueError):
        mcp_project.invoke(tmp_path, name, args)
