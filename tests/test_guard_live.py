"""Planted violations for Guard's static live checks."""

import pytest

from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.guard.live import MESSAGES, check_live
from vector2.devtools.scaffold.new import new_project, new_unit


def _write(root, files):
    for name, source in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")


def test_live_generated_project(tmp_path):
    new_project("shop", tmp_path)
    root = tmp_path / "shop"
    new_unit("sales", root)
    assert check_live(root, {}) == []


@pytest.mark.parametrize(("path", "source", "expected"), [
    ("app.py", "if True:\n\tpass  ", ["G101"]),
    ("app.py", "def broken(\n", ["G102", "G108"]),
    ("app.py", 'return "fixture-canary"\n', ["G102", "G108"]),
    ("app.py", """\
import vector2 as v

@v.unit
class Shop:
    @v.query(public=True)
    def sale(self, amount):
        return amount
""", ["G103"]),
    ("app.py", """\
from vector2 import contract as share, unit as component

@component
class Shop:
    @share
    async def sale(self, *amount, **details: dict) -> None:
        pass
""", ["G103"]),
    ("app.py", """\
from vector2 import command, unit

@unit
class Shop:
    @command
    def sale(self, amount: int) -> None:
        self.amount = amount
""", ["G104"]),
    ("app.py", "try:\n    pass\nexcept:\n    pass\n", ["G104"]),
    ("app.py", "from types import *\n", ["G104"]),
    ("app.py", """\
from vector2 import unit

@unit
class Shop:
    stock: Stock

@unit
class Stock:
    shop: Shop
""", ["G105"]),
    ("features/sales/unit.py", "from ..stock import models as records\n", ["G106"]),
    ("features/sales/unit.py", "from ..stock.unit import helper\n", ["G106"]),
    ("features/sales/unit.py", "from ..stock.schemas import _internal\n", ["G106"]),
    ("features/sales/unit.py", "from .. import stock as other\n", ["G106"]),
    ("tests/test_orders.py", "import fixture_dependency.internal as backend\n", ["G107"]),
    ("backends/local.py", "from . import hidden as alias\n", ["G107"]),
    ("backends/local.py", "from .hidden import item as alias\n", ["G107"]),
    ("backends/local.py", "from . import hidden_extra as allowed\n", []),
])
def test_live_corpus(tmp_path, path, source, expected):
    _write(tmp_path, {path: source})
    assert check_live(tmp_path, {"forbidden_imports": ["fixture_dependency", "backends.hidden"]}) == expected
    assert all(code in MESSAGES for code in expected)


def test_live_boundary_allows_public_unit_and_schemas(tmp_path):
    _write(tmp_path, {
        "features/stock/__init__.py": "from .unit import Stock\n",
        "features/stock/unit.py": "from vector2 import unit\nfrom .schemas import StockRow\n@unit\nclass Stock: pass\n",
        "features/stock/schemas.py": "class StockRow: pass\n",
        "features/sales/unit.py": """\
from vector2 import unit
from ..stock.unit import Stock as Inventory
from ..stock.schemas import StockRow

raise RuntimeError("fixture-canary")

@unit
class Sales:
    inventory: Inventory
""",
    })
    assert check_live(tmp_path, {}) == []


def test_live_module_import_cycle(tmp_path):
    _write(tmp_path, {"left.py": "import right\n", "right.py": "import left\n"})
    assert check_live(tmp_path, {}) == ["G105"]


@pytest.mark.parametrize(("path", "source"), [
    ("oversized.py", "#" * 65),
    ("private/secret.py", "pass\n"),
])
def test_live_incomplete_coverage(tmp_path, monkeypatch, path, source):
    _write(tmp_path, {path: source})
    monkeypatch.setattr(mcp_project, "_MAX_FILE_BYTES", 64)
    assert check_live(tmp_path, {}) == ["G108"]
    assert check_live(tmp_path / "missing", {}) == ["G108"]
