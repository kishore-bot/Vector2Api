"""`@query(share=True)`: equal reads that run at the same moment are computed
once, and nothing is kept."""

import asyncio

import pytest

from vector2 import App, Caller, ClientAddress, Conflict, StartupError, command, guard, query, unit
from conftest import TCP

runs: list[str] = []
hold = asyncio.Event()

TOKENS = {"ann": Caller("t", "ann"), "bob": Caller("t", "bob")}


@unit
class Reports:
    @query(share=True)
    async def total(self, year: int) -> str:
        runs.append(f"total {year}")
        await hold.wait()
        return f"{year}"

    @query(share=True)
    async def broken(self) -> str:
        runs.append("broken")
        await hold.wait()
        raise Conflict("no")

    @command
    async def change(self) -> str:
        return "changed"


async def together_after(client, *calls):
    """Sends the calls, lets them arrive, then lets the handlers go on."""
    waiting = [asyncio.ensure_future(client.call(*call[:2], headers=client.bearer(call[2]))) for call in calls]
    await asyncio.sleep(0.3)
    hold.set()
    return await asyncio.gather(*waiting)


@pytest.fixture(autouse=True)
def fresh():
    # Each test has its own loop, and an Event belongs to one.
    global hold
    hold = asyncio.Event()
    runs.clear()


async def test_equal_reads_run_once_and_nothing_is_kept(serving):
    async with serving(App(Reports, tokens=TOKENS, config=TCP)) as (client, _):
        one = ("GET", "/reports/total?year=2026", "ann")
        answers = await together_after(client, one, one, one)
        assert [(a.status, a.json) for a in answers] == [(200, "2026")] * 3
        assert runs == ["total 2026"]
        await client.call("GET", "/reports/total?year=2026", headers=client.bearer("ann"))
        assert runs == ["total 2026"] * 2


async def test_another_caller_or_argument_runs_again(serving):
    async with serving(App(Reports, tokens=TOKENS, config=TCP)) as (client, _):
        await together_after(
            client,
            ("GET", "/reports/total?year=2026", "ann"),
            ("GET", "/reports/total?year=2026", "bob"),
            ("GET", "/reports/total?year=2025", "ann"),
        )
        assert sorted(runs) == ["total 2025", "total 2026", "total 2026"]


async def test_one_error_is_told_to_all(serving):
    async with serving(App(Reports, tokens=TOKENS, config=TCP)) as (client, _):
        one = ("GET", "/reports/broken", "ann")
        answers = await together_after(client, one, one)
        assert [a.status for a in answers] == [409, 409]
        assert runs == ["broken"]


async def test_a_read_after_a_write_does_not_join_an_older_run(serving):
    async with serving(App(Reports, tokens=TOKENS, config=TCP)) as (client, _):
        ann = client.bearer("ann")
        first = asyncio.ensure_future(client.call("GET", "/reports/total?year=1", headers=ann))
        await asyncio.sleep(0.2)
        assert (await client.call("POST", "/reports/change", headers=ann)).status == 200
        second = asyncio.ensure_future(client.call("GET", "/reports/total?year=1", headers=ann))
        await asyncio.sleep(0.2)
        hold.set()
        assert [(await first).status, (await second).status] == [200, 200]
        assert runs == ["total 1", "total 1"]


async def test_a_client_that_leaves_does_not_cancel_the_others(serving):
    async with serving(App(Reports, tokens=TOKENS, config=TCP)) as (client, _):
        headers = client.bearer("ann")
        leaving = client.open("GET", "/reports/total?year=3", headers=headers)
        await asyncio.sleep(0.2)
        staying = asyncio.ensure_future(client.call("GET", "/reports/total?year=3", headers=headers))
        await asyncio.sleep(0.2)
        leaving.close()
        await asyncio.sleep(0.2)
        hold.set()
        assert (await staying).status == 200
        assert runs == ["total 3"]


@guard
class Any:
    def allow(self, call) -> bool:
        return True


def test_share_is_refused_where_one_answer_would_be_wrong():
    @unit
    class Where:
        @query(public=True, share=True)
        def here(self, client: ClientAddress) -> str:
            return "here"

    with pytest.raises(StartupError, match="ClientAddress"):
        App(Where, config=TCP)
    with pytest.raises(StartupError, match="guards and arounds would run for one"):
        App(Reports, guards=(Any,), tokens=TOKENS, config=TCP)
