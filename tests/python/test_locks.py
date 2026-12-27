"""Locks of a served app on SQLite: one worker at a time, per tenant, and for all
tenants from a job without a caller."""

import asyncio
import os

import pytest

from conftest import file_app, make_tables
from vector2 import Caller, command, unit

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


@pytest.fixture(autouse=True)
def callers(monkeypatch):
    import vector2

    made, tokens = vector2.App, {"ana": Caller("one", "ana"), "bob": Caller("two", "bob")}
    monkeypatch.setattr(vector2, "App", lambda *units, **more: made(*units, tokens=tokens, **more))
    INSIDE[:] = [0, 0]
    FENCES.clear()


async def test_one_at_a_time_for_each_tenant(serving, tmp_path):
    app = file_app(tmp_path, config(tmp_path), Reports)
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        ana, bob = client.bearer("ana"), client.bearer("bob")
        replies = await asyncio.gather(*(client.call("POST", "/reports/wait", headers=ana) for _ in range(4)))
        assert [reply.status for reply in replies] == [200] * 4, [reply.text for reply in replies]
        assert INSIDE == [0, 1] and sorted(reply.json for reply in replies) == [1, 2, 3, 4]
        first, second, other = await asyncio.gather(
            client.call("POST", "/reports/now", headers=ana), client.call("POST", "/reports/now", headers=ana),
            client.call("POST", "/reports/now", headers=bob))
        assert sorted([first.status, second.status]) == [200, 409] and other.status == 200


async def test_a_scheduled_job_takes_a_lock_of_all_tenants(serving, tmp_path):
    app = file_app(tmp_path, config(tmp_path, "[locks]\nglobal = true\n"), Reports)
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        for _ in range(80):
            if FENCES:
                break
            await asyncio.sleep(0.1)
        assert FENCES and FENCES[0] == 1
        reply = await client.call("POST", "/reports/wait", headers=client.bearer("bob"))
        assert reply.status == 200 and reply.json > FENCES[0]
