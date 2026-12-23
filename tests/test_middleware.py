"""@before and @after: order, results and errors, cancellation, scope, misuse,
and no cost when no middleware is registered."""

import asyncio

import pytest

from vector2 import App, Caller, StartupError, after, before, query, unit
from vector2.core.middleware import Call, Outcome, _caller_of
from vector2.core.osfs import selector_loop_factory


def operation(app, name):
    return next(o for o in app._operations if o.name == name)


def run(app, name, *args):
    found = operation(app, name)
    if found.is_async:
        return asyncio.run(found.call(*args), loop_factory=selector_loop_factory())
    return found.call(*args)


def test_no_middleware_means_the_handler_is_called_directly():
    @unit
    class Plain:
        @query(public=True)
        def value(self) -> int:
            return 7

    app = App(Plain, config={})
    found = operation(app, "Plain.value")
    assert found.middleware == ()
    assert not found.is_async
    assert found.call.__name__ != "run"
    assert run(app, "Plain.value") == 7


def test_order_is_global_then_unit_then_operation_and_after_is_reversed():
    log = []

    async def global_before(call: Call):
        log.append("global before")

    async def unit_before(call: Call):
        log.append("unit before")

    async def op_before(call: Call):
        log.append("operation before")

    async def op_after(call: Call, outcome: Outcome):
        log.append("operation after")

    async def unit_after(call: Call, outcome: Outcome):
        log.append("unit after")

    async def global_after(call: Call, outcome: Outcome):
        log.append("global after")

    @before(unit_before)
    @after(unit_after)
    @unit
    class Orders:
        @before(op_before)
        @after(op_after)
        @query(public=True)
        def recent(self) -> str:
            log.append("handler")
            return "done"

    app = App(Orders, config={}, middleware=[before(global_before), after(global_after)])
    assert run(app, "Orders.recent") == "done"
    assert log == [
        "global before", "unit before", "operation before", "handler",
        "operation after", "unit after", "global after",
    ]
    assert operation(app, "Orders.recent").middleware == (
        "before global_before", "after global_after",
        "before unit_before", "after unit_after",
        "before op_before", "after op_after",
    )


def test_stacked_decorators_run_the_top_one_first():
    log = []

    async def first(call: Call):
        log.append("first")

    async def second(call: Call):
        log.append("second")

    @unit
    class Orders:
        @before(first)
        @before(second)
        @query(public=True)
        def recent(self) -> None:
            log.append("handler")

    app = App(Orders, config={})
    run(app, "Orders.recent")
    assert log == ["first", "second", "handler"]


def test_after_sees_the_result_and_may_change_it():
    seen = []

    async def record(call: Call, outcome: Outcome):
        seen.append((call.operation, outcome.result, outcome.error))
        outcome.result = outcome.result * 2

    @unit
    class Orders:
        @after(record)
        @query(public=True)
        async def count(self) -> int:
            return 21

    app = App(Orders, config={})
    assert run(app, "Orders.count") == 42
    assert seen == [("Orders.count", 21, None)]


def test_a_failing_before_stops_the_handler_and_after_sees_the_error():
    seen = []
    ran = []

    async def refuse(call: Call):
        raise PermissionError("closed for maintenance")

    async def record(call: Call, outcome: Outcome):
        seen.append(outcome.error)

    @unit
    class Orders:
        @before(refuse)
        @after(record)
        @query(public=True)
        def recent(self) -> None:
            ran.append(True)

    app = App(Orders, config={})
    with pytest.raises(PermissionError, match="maintenance"):
        run(app, "Orders.recent")
    assert ran == []
    assert len(seen) == 1 and isinstance(seen[0], PermissionError)


def test_an_after_hook_can_turn_an_error_into_a_result():
    async def recover(call: Call, outcome: Outcome):
        if outcome.error is not None:
            outcome.error = None
            outcome.result = "fallback"

    @unit
    class Orders:
        @after(recover)
        @query(public=True)
        def recent(self) -> str:
            raise ValueError("boom")

    app = App(Orders, config={})
    assert run(app, "Orders.recent") == "fallback"


def test_an_error_raised_by_an_after_hook_replaces_the_handler_error():
    async def replace(call: Call, outcome: Outcome):
        raise KeyError("replaced")

    @unit
    class Orders:
        @after(replace)
        @query(public=True)
        def recent(self) -> None:
            raise ValueError("original")

    app = App(Orders, config={})
    with pytest.raises(KeyError, match="replaced"):
        run(app, "Orders.recent")


def test_cancellation_runs_the_after_hooks_and_is_raised_again():
    seen = []

    async def record(call: Call, outcome: Outcome):
        seen.append(type(outcome.error))

    @unit
    class Orders:
        @after(record)
        @query(public=True)
        async def slow(self) -> int:
            await asyncio.sleep(60)
            return 1

    app = App(Orders, config={})

    async def main():
        task = asyncio.ensure_future(operation(app, "Orders.slow").call())
        await asyncio.sleep(0)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task

    asyncio.run(main(), loop_factory=selector_loop_factory())
    assert seen == [asyncio.CancelledError]


def test_sync_handler_is_wrapped_and_keeps_its_value():
    log = []

    async def note(call: Call):
        log.append(call.caller)

    @unit
    class Orders:
        @before(note)
        @query(public=True)
        def total(self) -> int:
            return 3

    app = App(Orders, config={})
    assert operation(app, "Orders.total").is_async
    assert run(app, "Orders.total") == 3
    assert log == [None]


def test_scope_of_a_unit_does_not_reach_other_units():
    async def only_orders(call: Call):
        pass

    @before(only_orders)
    @unit
    class Orders:
        @query(public=True)
        def recent(self) -> None:
            pass

    @unit
    class Stock:
        @query(public=True)
        def level(self) -> int:
            return 1

    app = App(Orders, Stock, config={})
    assert operation(app, "Orders.recent").middleware == ("before only_orders",)
    assert operation(app, "Stock.level").middleware == ()
    assert run(app, "Stock.level") == 1


def test_only_async_hooks_are_accepted():
    def sync_hook(call):
        pass

    with pytest.raises(TypeError, match="async def"):
        before(sync_hook)
    with pytest.raises(TypeError, match="async def"):
        after(sync_hook)


def test_placing_middleware_on_a_plain_method_is_a_startup_error():
    async def note(call: Call):
        pass

    @unit
    class Orders:
        @before(note)
        def helper(self) -> None:
            pass

        @query(public=True)
        def recent(self) -> None:
            pass

    with pytest.raises(StartupError, match="not an operation"):
        App(Orders, config={})


def test_middleware_argument_must_be_before_or_after():
    @unit
    class Orders:
        @query(public=True)
        def recent(self) -> None:
            pass

    with pytest.raises(StartupError, match="before"):
        App(Orders, config={}, middleware=[lambda call: None])


def test_middleware_cannot_be_placed_on_a_value_that_is_not_a_unit_or_method():
    async def note(call: Call):
        pass

    with pytest.raises(TypeError):
        before(note)("not a method")


def test_before_sees_the_caller_of_a_query():
    seen = []

    async def note(call: Call):
        seen.append(call.caller)

    @unit
    class Orders:
        @before(note)
        @query(allow="orders:read")
        def recent(self, caller: Caller) -> str:
            return caller.tenant

    app = App(Orders, config={}, tokens={"blue": Caller("blue")})
    assert run(app, "Orders.recent", Caller("blue")) == "blue"
    assert seen == [Caller("blue")]


def test_a_command_takes_its_caller_from_the_again_handle():
    class FakeAgain:
        caller = Caller("red")

    assert _caller_of((FakeAgain(),), True) == Caller("red")
    assert _caller_of((Caller("red"), 1), False) == Caller("red")
    assert _caller_of((1,), False) is None
