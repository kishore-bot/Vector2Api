"""`vector2.jobs` in a whole app. VECTOR2_TEST_JOBS_DB holds the `[db]` lines of
a SQLite database whose tables are made (`vector2 migrate`); without it only the
first tests run."""

import asyncio
import collections
import contextlib
import os
import pathlib
import signal
import subprocess
import sys

import pytest

from vector2 import App, _loop
from vector2.db import context
from vector2.jobs import job_id
from vector2.jobs._later import _plain

import shop
from shop import MARKS, SEEN, Shop, config

DATABASE = os.environ.get("VECTOR2_TEST_JOBS_DB")
needs_database = pytest.mark.skipif(not DATABASE, reason="VECTOR2_TEST_JOBS_DB is not set")


def test_job_id_is_only_inside_a_job():
    with pytest.raises(RuntimeError, match="inside a running job"):
        job_id()


def test_a_job_cannot_take_what_json_has_no_form_for():
    with pytest.raises(TypeError, match="plain values"):
        _plain(object())


@contextlib.asynccontextmanager
async def served(jobs: str = ""):
    SEEN.clear()
    MARKS.clear()
    async with App(Shop, config=config(DATABASE, jobs)).serve(port=0) as server:
        yield server


async def until(test, seconds: float = 10) -> None:
    async with asyncio.timeout(seconds):
        while not test():
            await asyncio.sleep(0.05)


@needs_database
async def test_a_job_runs_with_its_id_and_a_key_gives_the_waiting_one():
    async with served():
        number = await Shop().receipt.later("a-1", copies=2)
        await until(lambda: ("a-1", 2, number) in SEEN)
        first, second = await Shop().twice("a-2")
        assert first == second


@needs_database
async def test_wrong_names_fail_where_the_job_is_asked_for():
    async with served():
        with pytest.raises(TypeError):
            await Shop().receipt.later("a", colour="red")
        with pytest.raises(Exception, match="needs order"):
            await Shop().receipt.later()
        # A positional value would be taken for the Caller.
        with pytest.raises(Exception, match="Pass each by its name"):
            await Shop().mine.later("x")


@needs_database
async def test_later_is_refused_in_a_query():
    async with served():
        # The scope of a query, which the engine enters for a route.
        async with context.around(None, False, None):
            with pytest.raises(RuntimeError, match="@query"):
                await Shop().look()


@needs_database
async def test_a_job_is_stored_with_the_transaction_of_the_command_or_not_at_all():
    async with served():
        with pytest.raises(LookupError):
            async with context.around(None, True, None):
                await Shop().receipt.later("undone")
                raise LookupError
        async with context.around(None, True, None):
            await Shop().receipt.later("done")
        await until(lambda: any(seen[0] == "done" for seen in SEEN))
        await asyncio.sleep(0.5)
        assert [seen[0] for seen in SEEN] == ["done"]


@needs_database
async def test_a_job_with_a_caller_asked_outside_a_request_is_dead(caplog):
    async with served():
        number = await Shop().mine.later(note="x")
        await until(lambda: f"{number} is dead" in caplog.text)


@needs_database
async def test_a_plain_call_runs_at_once():
    async with served():
        with pytest.raises(RuntimeError, match="inside a running job"):
            await Shop().receipt("now")


@needs_database
async def test_a_dead_job_keeps_its_input_out_of_the_log(caplog):
    async with served():
        await Shop().broken.later("do-not-show")
        await until(lambda: "is dead after 1 tries" in caplog.text)
    # The lines of the module. The engine also logs the traceback of the job,
    # which holds whatever the job put into its exception.
    lines = [record.getMessage() for record in caplog.records]
    assert not any("do-not-show" in line for line in lines if line.startswith("jobs:"))


@needs_database
def test_a_schedule_on_two_processes_runs_once_for_each_time(tmp_path):
    marks = tmp_path / "marks"
    settings = tmp_path / "vector.toml"
    settings.write_text(config(DATABASE), encoding="utf-8")
    command = [sys.executable, shop.__file__, str(settings), "6", str(marks)]
    both = [subprocess.Popen(command) for _ in range(2)]
    assert [one.wait(timeout=60) for one in both] == [0, 0]
    runs = collections.Counter(line.split()[1] for line in marks.read_text(encoding="utf-8").splitlines())
    # One run for each second, never one time twice.
    assert 3 <= len(runs) <= 8 and set(runs.values()) == {1}


class Commands:
    def __init__(self, *jobs):
        self.jobs = list(jobs)
        self.answers = []

    def next(self):
        return self.jobs.pop(0) if self.jobs else None

    def done(self, code, text):
        self.answers.append((code, text))


@needs_database
@pytest.mark.skipif(sys.platform == "win32", reason="the test sends SIGTERM to itself")
@pytest.mark.parametrize("workers", [0, 2])
def test_jobs_run_runs_jobs_until_a_signal(workers, tmp_path):
    SEEN.clear()
    MARKS[:] = [str(tmp_path / "marks")]
    app = App(Shop, config=config(DATABASE, f"workers = {workers}\n"))
    commands = Commands(("jobs.command/1", "", ["run", "--workers", "2"]))

    async def stop_when_run():
        await until(lambda: pathlib.Path(MARKS[0]).exists())
        os.kill(os.getpid(), signal.SIGTERM)

    async def main():
        stopping = asyncio.ensure_future(stop_when_run())
        await _loop._served(app, commands, str(tmp_path), "dev")
        await stopping

    asyncio.run(main())
    assert commands.answers == [(0, "")]
