"""For whom a `@db` call runs (`vector2._rights`): what goes to the database, and
that nobody who said nothing gets unfiltered rows. No database is needed."""

import asyncio

import pytest
from vector2 import _rights
from vector2.db import context
from vector2.errors import VectorError


@pytest.fixture(autouse=True)
def no_rules():
    # An app of an earlier test of this process may have had rules.
    context.require(False)
    yield
    context.require(False)


@pytest.fixture
def rules():
    context.require(True)


def test_an_app_without_rules_sends_what_it_sends_today() -> None:
    assert context.sent(None) == (None,)
    assert context.sent(_rights.OWN) == (None,)
    # Rights with sets are never dropped, whatever another app of the process loaded.
    assert context.sent(_rights.Rights((0,), "ann", ())) == (((0,), "ann", ()),)


def test_a_call_that_nobody_spoke_for_is_refused(rules) -> None:
    with pytest.raises(VectorError, match="does not know for whom"):
        context.sent(None)


def test_no_caller_leaves_the_item_out_so_the_database_refuses_ruled_plans(rules) -> None:
    assert context.sent(_rights.no_caller("Board.live")) == ()
    assert context.sent(_rights.OWN) == (((), None, ()),)
    # A missing user goes as NULL with the sets: the database compares nothing with it.
    assert context.sent(_rights.Rights((0,), None, ())) == (((0,), None, ()),)


def test_the_apps_own_time_ends_also_for_a_task_that_it_left_behind() -> None:
    async def main() -> None:
        go = asyncio.Event()

        async def left():
            await go.wait()
            return _rights.held()

        with _rights.owned():
            assert _rights.held() is _rights.OWN
            task = asyncio.create_task(left())
        assert _rights.held() is None
        go.set()
        assert await task is None

    asyncio.run(main())
