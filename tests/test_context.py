"""What a coding agent learns about a project: the code, its users and the decisions."""

from datetime import date

import pytest
from context_shop import edit, make

from vector2.devtools.context.decisions import Draft, confirm_text, read_decisions, write_text
from vector2.devtools.context.find import find
from vector2.devtools.context.index import Reader
from vector2.devtools.context.uses import Impact, Unclear, who_uses

SHOW, PLACE = "features.orders.unit.Orders.show", "features.orders.unit.Orders.place"
CHARGE, ORDER = "features.payments.unit.Payments.charge", "features.orders.models.Order"


@pytest.fixture
def shop(tmp_path):
    return make(tmp_path)


def impact(shop, name) -> Impact:
    found = who_uses(Reader(shop).read(), name)
    assert isinstance(found, Impact), found
    return found


# The index


def test_the_index_knows_each_declaration_with_its_place(shop):
    symbols = Reader(shop).read().symbols
    assert {name: symbols[name].kind for name in (SHOW, ORDER, "features.orders.unit.Orders", CHARGE,
                                                  "features.payments.unit.Payments.settle",
                                                  "features.orders.unit.round_up", "features.orders.schemas.NewOrder",
                                                  "features.orders.models.Order.total", "tests.test_orders.test_place")
            } == {SHOW: "route", ORDER: "model", "features.orders.unit.Orders": "unit", CHARGE: "route",
                  "features.payments.unit.Payments.settle": "job", "features.orders.unit.round_up": "function",
                  "features.orders.schemas.NewOrder": "dataclass", "features.orders.models.Order.total": "field",
                  "tests.test_orders.test_place": "test"}
    place = symbols[PLACE]
    assert (place.file, place.line) == ("features/orders/unit.py", 13)
    assert place.signature == "async def place(self, body: NewOrder) -> Order" and place.about == "Stores a new order."


def test_values_and_secrets_never_leave_the_index(shop):
    token = "ghp_" + "Z" * 36
    edit(shop, "features/orders/unit.py", "Rounds money to full cents.", f"Uses {token}.")
    edit(shop, "features/orders/unit.py", "amount: Decimal) -> Decimal:", 'amount: Decimal, key: str = "hidden-value") -> Decimal:')
    shown = repr(find(Reader(shop).read(), [], "round_up")) + repr(find(Reader(shop).read(), [], "NewOrder"))
    assert "round_up" in shown and "hidden-value" not in shown and token not in shown and "private-default" not in shown


def test_a_changed_file_is_read_again_and_the_others_are_not(shop, monkeypatch):
    from vector2.devtools.context import index

    reader, parsed = Reader(shop), []
    read = index._read
    monkeypatch.setattr(index, "_read", lambda path, tree: parsed.append(str(path)) or read(path, tree))
    reader.read()
    parsed.clear()
    assert SHOW in reader.read().symbols and parsed == []
    edit(shop, "features/orders/unit.py", "async def show", "async def see")
    assert SHOW not in reader.read().symbols and parsed == ["features/orders/unit.py"]


# Who uses it


def test_a_call_through_an_injected_unit_is_found(shop):
    found = impact(shop, "Orders.show")
    assert [(use.user, use.file, use.lines) for use in found.direct] == [(CHARGE, "features/payments/unit.py", [12])]
    # `settle` calls `charge`, so a change of `show` can break the job.
    assert found.jobs == ["features.payments.unit.Payments.settle"] and CHARGE in found.routes
    assert found.complete


def test_a_test_that_names_the_operation_in_a_text_is_found(shop):
    assert impact(shop, "Orders.place").tests == ["tests.test_orders.test_place"]
    assert impact(shop, "round_up").tests == ["tests.test_orders.test_place"]


def test_a_value_without_a_known_class_is_only_possible(shop):
    found = impact(shop, "Order.total")
    assert CHARGE in [use.user for use in found.possible] and CHARGE not in [use.user for use in found.direct]


def test_nobody_is_only_said_when_every_file_was_read(shop):
    assert "No code uses it" in impact(shop, "Payments.settle").advice
    (shop / "features/orders/broken.py").write_text("def broken(:\n")
    found = impact(shop, "Payments.settle")
    assert not found.complete and "could not be read" in found.advice


def test_inherited_methods_and_other_names_lead_to_the_same_code(shop):
    (shop / "features/orders/more.py").write_text(
        "from features.orders.unit import Orders as Base\n\n\nclass Special(Base):\n    pass\n\n\n"
        "async def run(special: Special) -> None:\n    await special.show(1)\n")
    assert "features.orders.more.run" in [use.user for use in impact(shop, "Orders.show").direct]


def test_a_name_that_fits_twice_or_never_is_not_guessed(shop):
    edit(shop, "features/payments/unit.py", "def log(", "def show(")
    index = Reader(shop).read()
    assert who_uses(index, "show") == Unclear(sorted([SHOW, "features.payments.unit.Payments.show"]),
                                              "Ask again with one of these full names.")
    assert who_uses(index, "refund").candidates == []


# Where does it belong


def test_the_words_of_a_task_lead_to_the_feature(shop):
    found = find(Reader(shop).read(), [], "charge the card of a customer")
    assert found.found[0].name == CHARGE and found.belongs_to[0].feature == "features/payments"
    orders = find(Reader(shop).read(), [], "new orders with rounding").belongs_to[0]
    assert orders.feature == "features/orders" and orders.tests == ["tests/test_orders.py"]
    assert "features.orders.unit.Orders" in orders.public and ORDER not in orders.public


def test_a_new_subject_gets_no_wrong_place(shop):
    found = find(Reader(shop).read(), [], "weather forecast")
    assert found.found == [] and found.belongs_to == [] and "create_unit" in found.advice
    # One word fits by chance. The agent must see that the rest does not exist.
    found = find(Reader(shop).read(), [], "customer registration")
    assert found.unknown == ["registration"] and "Nothing here is about: registration" in found.advice


def test_a_caller_is_one_entry_with_all_its_lines(shop):
    direct = impact(shop, "features.orders.models.Order").direct
    assert [use.lines for use in direct if use.user == SHOW] == [[18, 19]]
    assert len({use.user for use in direct}) == len(direct)


# Decisions


def remember(shop, **draft):
    path, text = write_text(shop, Reader(shop).read(), Draft(**draft), date(2026, 12, 25))
    file = shop / path
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(text, encoding="utf-8", newline="\n")
    return path


def test_a_decision_is_stale_only_when_its_own_code_changes(shop):
    path = remember(shop, title='Cents are "exact"', why="Floats lost a cent.\n+++\nIn March.",
                    about=("features.orders.unit.round_up",))
    assert path == "docs/decisions/0001-cents-are-exact.md"
    edit(shop, "features/orders/unit.py", "@query", "# A comment, and other code.\n    @query")
    edit(shop, "features/orders/unit.py", "db.get(Order, id)", "db.find(Order, id)")
    (one,), broken = read_decisions(shop, Reader(shop).read())
    assert (one.title, one.status, one.stale, broken) == ('Cents are "exact"', "active", [], [])
    assert one.why == "Floats lost a cent.\n+++\nIn March."
    edit(shop, "features/orders/unit.py", '"0.01"', '"0.001"')
    (one,), _ = read_decisions(shop, Reader(shop).read())
    assert one.stale == ["features.orders.unit.round_up"]
    file, text = confirm_text(shop, Reader(shop).read(), "0001")
    file.write_text(text, encoding="utf-8", newline="\n")
    assert read_decisions(shop, Reader(shop).read())[0][0].stale == []


def test_a_newer_decision_replaces_an_older_one(shop):
    remember(shop, title="Round up", why="Old.")
    remember(shop, title="Round half even", why="New.", replaces="0001", kind="lesson")
    found, _ = read_decisions(shop, Reader(shop).read())
    assert [(one.id, one.status, one.kind) for one in found] == [("0001", "replaced", "decision"),
                                                                 ("0002", "active", "lesson")]


def test_find_code_brings_the_decision_about_the_code(shop):
    remember(shop, title="Cents", why="Exact.", about=("features.orders.unit.round_up",))
    index = Reader(shop).read()
    decisions, _ = read_decisions(shop, index)
    assert [one.id for one in find(index, decisions, "round_up").decisions] == ["0001"]
    assert find(index, decisions, "charge the card").decisions == []


@pytest.mark.parametrize("draft", (
    dict(title="", why="x"), dict(title="two\nlines", why="x"), dict(title="x", why=" "), dict(title="x", why="y" * 5000),
    dict(title="x", why="y", kind="rule"), dict(title="x", why="y", replaces="../1"), dict(title="???", why="y"),
    dict(title="x", why="y", about=('a"] = 1\n[x',)), dict(title="x", why="ghp_" + "Z" * 36),
))
def test_a_bad_decision_is_refused(draft):
    with pytest.raises(ValueError):
        Draft(**draft)


def test_a_decision_about_code_that_is_not_there_is_refused(shop):
    with pytest.raises(ValueError, match="There is no features.orders.unit.nothing"):
        remember(shop, title="x", why="y", about=("features.orders.unit.nothing",))


def test_a_file_that_is_no_decision_counts_for_nothing(shop):
    remember(shop, title="Fine", why="y")
    (shop / "docs/decisions/0002-bad.md").write_text("+++\ntitle = 1\n+++\nwhy\n")
    (shop / "docs/decisions/0003-link.md").symlink_to(shop / "docs/decisions/0001-fine.md")
    found, broken = read_decisions(shop, Reader(shop).read())
    assert [one.id for one in found] == ["0001"] and broken == ["docs/decisions/0002-bad.md"]
