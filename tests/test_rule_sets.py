"""Named rule sets: one bundle of operation options, applied by name."""

from collections.abc import AsyncIterator

import pytest

from vector2 import App, Caller, command, query, rules, stream, unit
from vector2.core.rules import RuleSet

Admin = rules(allow="orders:admin", isolation="serializable")
ReadOnly = rules(allow="orders:read")
TOKENS = {"admin": Caller("admin")}


def test_a_rule_set_is_plain_data_and_only_takes_known_options():
    assert isinstance(Admin, RuleSet)

    with pytest.raises(TypeError, match="cannot set deadline"):
        rules(deadline="2s")
    with pytest.raises(TypeError, match="at least one option"):
        rules()
    with pytest.raises(TypeError, match="True or False"):
        rules(essential="yes")


def test_a_rule_set_sets_the_options_of_each_operation_that_uses_it():
    @unit
    class Orders:
        @command(Admin)
        async def close_month(self) -> None:
            pass

        @query(ReadOnly, path="/list")
        def recent(self) -> None:
            pass

        @command(Admin, path="/rebuild")
        async def rebuild(self) -> None:
            pass

    app = App(Orders, config={}, tokens=TOKENS)
    by_name = {o.name: o for o in app._operations}
    close = by_name["Orders.close_month"]
    assert close.allow == "orders:admin"
    assert close.isolation == "serializable"
    assert close.rules == (("allow", "orders:admin", "rule set"), ("isolation", "serializable", "rule set"))
    assert close.path == "/orders/close-month"
    assert by_name["Orders.recent"].path == "/orders/list"
    assert by_name["Orders.recent"].allow == "orders:read"
    assert by_name["Orders.recent"].isolation == "read committed"
    assert by_name["Orders.rebuild"].path == "/orders/rebuild"


def test_an_operation_without_a_rule_set_has_no_rules_text():
    @unit
    class Orders:
        @query(public=True)
        def recent(self) -> None:
            pass

    app = App(Orders, config={}, tokens=TOKENS)
    assert app._operations[0].rules == ()


def test_a_keyword_overrides_one_option_and_the_others_stay():
    @unit
    class Orders:
        @command(Admin, isolation="repeatable read")
        async def close_month(self) -> None:
            pass

    app = App(Orders, config={}, tokens=TOKENS)
    close = app._operations[0]
    assert close.isolation == "repeatable read"
    assert close.allow == "orders:admin"
    assert close.rules == (
        ("allow", "orders:admin", "rule set"),
        ("isolation", "repeatable read", "decorator"),
    )


def test_a_rule_set_option_the_decorator_does_not_take_is_refused():
    with pytest.raises(TypeError):
        @unit
        class Orders:
            @stream(Admin)
            async def watch(self) -> AsyncIterator[int]:
                yield 1


def test_mcp_false_keeps_an_operation_out_of_mcp_and_shows_in_the_compiled_operation():
    @unit
    class Orders:
        @query(public=True, mcp=False)
        def secret(self) -> None:
            pass

        @query(public=True)
        def visible(self) -> None:
            pass

    app = App(Orders, config={}, tokens=TOKENS)
    by_name = {o.name: o for o in app._operations}
    assert by_name["Orders.secret"].mcp is False
    assert by_name["Orders.visible"].mcp is True


def test_a_rule_set_does_not_leak_into_other_units():
    @unit
    class Orders:
        @command(Admin)
        async def close_month(self) -> None:
            pass

    @unit
    class Stock:
        @query(public=True)
        def level(self) -> int:
            return 1

    app = App(Orders, Stock, config={}, tokens=TOKENS)
    stock = next(o for o in app._operations if o.name == "Stock.level")
    assert stock.allow is None
    assert stock.isolation == "read committed"
    assert not stock.rules
