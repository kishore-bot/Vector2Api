"""`vector explain --borders`, `vector split` and `vector join`: the border check and the split plan. Nothing is moved."""

import sys

import pytest

from vector2.devtools.checks.borders import borders_report, cycles_of, Edge, split_plan
from vector2.cli.main import main
from vector2.devtools.scaffold.new import new_project, new_unit
from vector2.core.errors import CliError

PAYMENTS_UNIT = '''\
from vector2 import command, unit

from features.payments.schemas import Receipt


@unit
class Payments:
    @command(allow="payments:charge")
    async def charge(self, order: str) -> Receipt:
        return Receipt(order)
'''

PAYMENTS_MODELS = '''\
from vector2 import Model, key


class Payment(Model):
    id: int = key()
'''

ORDERS_UNIT = '''\
from vector2 import unit

from features.payments.unit import Payments


@unit
class Orders:
    payments: Payments
'''


@pytest.fixture
def shop(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    new_project("shop", tmp_path)
    root = tmp_path / "shop"
    monkeypatch.chdir(root)
    new_unit("orders", root)
    new_unit("payments", root)
    (root / "features" / "payments" / "unit.py").write_text(PAYMENTS_UNIT, encoding="utf-8")
    (root / "features" / "payments" / "models.py").write_text(PAYMENTS_MODELS, encoding="utf-8")
    (root / "features" / "orders" / "unit.py").write_text(ORDERS_UNIT, encoding="utf-8")
    return root


def snapshot(root):
    return {path: path.read_bytes() for path in sorted(root.rglob("*")) if path.is_file()}


def test_clean_borders_pass(shop, capsys):
    assert main(["explain", "--borders"]) == 0
    out = capsys.readouterr().out
    assert "orders -> payments" in out
    assert "0 border problem(s), 0 cycle(s)" in out


def test_private_import_breaks_the_border(shop, capsys):
    (shop / "features" / "orders" / "unit.py").write_text(
        ORDERS_UNIT + "from features.payments.models import Payment\n", encoding="utf-8"
    )
    assert main(["explain", "--borders"]) == 1
    out = capsys.readouterr().out
    assert "BREAKS: models is private to payments" in out


def test_cycle_is_reported(shop, capsys):
    (shop / "features" / "payments" / "unit.py").write_text(
        PAYMENTS_UNIT + "from features.orders.unit import Orders\n", encoding="utf-8"
    )
    assert main(["explain", "--borders"]) == 1
    assert "CYCLE: orders, payments" in capsys.readouterr().out


def test_borders_option_rejects_an_operation(shop, capsys):
    assert main(["explain", "--borders", "app.py", "Orders.place"]) == 1
    assert "Leave out the operation" in capsys.readouterr().err


def test_services_shape_refuses_a_call_into_another_service(tmp_path):
    for service, feature in (("hello", "hello"), ("billing", "billing")):
        home = tmp_path / "services" / service / "features" / feature
        home.mkdir(parents=True)
        (home / "unit.py").write_text("", encoding="utf-8")
    (tmp_path / "vector.toml").write_text('[shape]\nkind = "services"\n', encoding="utf-8")
    hello = tmp_path / "services" / "hello" / "features" / "hello" / "unit.py"
    hello.write_text("from features.billing.unit import Billing\n", encoding="utf-8")
    text, problems = borders_report(tmp_path)
    assert problems == 1
    assert "lives in service billing" in text


def test_split_plan_lists_the_parts_and_writes_nothing(shop, capsys):
    before = snapshot(shop)
    assert main(["split", "payments"]) == 0
    out = capsys.readouterr().out
    assert "Tables it owns: Payment" in out
    assert "Routes other services would call: Payments.charge (command)" in out
    assert "Called by: orders" in out
    assert "Status: ready for review." in out
    assert snapshot(shop) == before


def test_split_is_blocked_by_a_private_import(shop, capsys):
    (shop / "features" / "orders" / "unit.py").write_text(
        ORDERS_UNIT + "from features.payments.models import Payment\n", encoding="utf-8"
    )
    assert main(["split", "payments"]) == 1
    out = capsys.readouterr().out
    assert "Border problems that block the split" in out
    assert "Status: BLOCKED" in out


def test_split_unknown_feature_is_refused(shop, capsys):
    assert main(["split", "ghost"]) == 1
    assert "no feature 'ghost'" in capsys.readouterr().err


def test_join_is_refused_for_now(shop, capsys):
    before = snapshot(shop)
    assert main(["join", "orders"]) == 1
    assert "not built yet" in capsys.readouterr().err
    assert snapshot(shop) == before


def test_cycles_of_finds_groups_only():
    edges = [
        Edge("a", "b", "", 1, "", ""),
        Edge("b", "a", "", 1, "", ""),
        Edge("b", "c", "", 1, "", ""),
    ]
    assert cycles_of(edges) == [["a", "b"]]


def test_split_plan_needs_a_real_feature(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    with pytest.raises(CliError, match="no feature"):
        split_plan("orders", tmp_path)
