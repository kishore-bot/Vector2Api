"""Locks of a served app on SQLite: one worker at a time, per tenant, and for all
tenants from a job without a caller."""

import asyncio
import os
from concurrent.futures import ThreadPoolExecutor

import pytest

from conftest import make_tables
from vector2 import App, Caller, command, unit

pytest.importorskip("vector2.locks")
if not os.environ.get("VECTOR2_TEST_JOBS_DB"):
    pytest.skip("VECTOR2_TEST_JOBS_DB is not set: no database for this test", allow_module_level=True)

from vector2.jobs import job  # noqa: E402
from vector2.locks import Locks  # noqa: E402

INSIDE = [0, 0]
FENCES: list[int] = []


async def work(locks, wait):
    async with locks.hold("report", seconds=5, wait=wait) as held:
        INSIDE[0] += 1
        INSIDE[1] = max(INSIDE)
        await asyncio.sleep(0.05)
        INSIDE[0] -= 1
        FENCES.append(held.fence)
        return held.fence


@unit(path="/reports")
class Reports:
    locks: Locks

    @command(path="/wait")
    async def waits(self) -> int:
        return await work(self.locks, 10)

    @command(path="/now")
    async def now(self) -> int:
        return await work(self.locks, 0)

    @job(every="1s", retries=0)
    async def nightly(self) -> None:
        await work(self.locks, 5)


def config(folder, more=""):
    return ('[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "jobs", "locks"]\n'
            f'[db]\nkind = "sqlite"\nname = "{(folder / "locks_test.db").as_posix()}"\n{more}')


async def made(folder, more=""):
    INSIDE[:] = [0, 0]
    FENCES.clear()
    options = {"config": config(folder, more), "tokens": {"ana": Caller("one", "ana"), "bob": Caller("two", "bob")}}
    await make_tables(App(Reports, **options), folder)
    return App(Reports, **options)


async def test_one_at_a_time_for_each_tenant(serving, tmp_path):
    async with serving(await made(tmp_path)) as (client, _):
        ana, bob = client.bearer("ana"), client.bearer("bob")
        replies = await asyncio.gather(*(client.call("POST", "/reports/wait", headers=ana) for _ in range(4)))
        assert [reply.status for reply in replies] == [200] * 4, [reply.text for reply in replies]
        assert INSIDE == [0, 1] and sorted(reply.json for reply in replies) == [1, 2, 3, 4]
        first, second, other = await asyncio.gather(
            client.call("POST", "/reports/now", headers=ana), client.call("POST", "/reports/now", headers=ana),
            client.call("POST", "/reports/now", headers=bob))
        assert sorted([first.status, second.status]) == [200, 409] and other.status == 200


async def test_a_scheduled_job_takes_a_lock_of_all_tenants(serving, tmp_path):
    async with serving(await made(tmp_path, "[locks]\nglobal = true\n")) as (client, _):
        for _ in range(80):
            if FENCES:
                break
            await asyncio.sleep(0.1)
        assert FENCES and FENCES[0] == 1
        reply = await client.call("POST", "/reports/wait", headers=client.bearer("bob"))
        assert reply.status == 200 and reply.json > FENCES[0]


@unit(path="/crowd")
class Crowd:
    locks: Locks

    @command(path="/hold")
    async def hold(self, name: str, take: float, wait: int = 0) -> str:
        async with self.locks.hold(name, seconds=3, wait=wait):
            await asyncio.sleep(take)
        return "done"


async def test_many_who_wait_stop_neither_the_holder_nor_another_lock(serving, tmp_path):
    """Each waiting call was one of the 64 that the module runs at once: the renewal and
    the release of the holder stood behind them, and it lost its lock."""
    options = {"config": config(tmp_path), "tokens": {"ana": Caller("one", "ana")}}
    await make_tables(App(Crowd, **options), tmp_path)
    async with serving(App(Crowd, **options)) as (client, _):
        ana = client.bearer("ana")
        # The client has a thread for each call that is open.
        asyncio.get_running_loop().set_default_executor(ThreadPoolExecutor(120))

        def ask(query):
            return asyncio.create_task(client.call("POST", f"/crowd/hold?{query}", headers=ana))

        # Longer than the lock lasts without a renewal.
        holder = ask("name=report&take=4.5")
        await asyncio.sleep(0.3)
        crowd = [ask("name=report&take=0&wait=8") for _ in range(90)]
        await asyncio.sleep(0.7)
        async with asyncio.timeout(2):
            other = await ask("name=other&take=0")
        assert other.status == 200, other.text
        assert (await holder).status == 200, (await holder).text
        assert {reply.status for reply in await asyncio.gather(*crowd)} == {200}
