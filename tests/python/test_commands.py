"""The coroutine of `vector2 NAME` (`vector2._loop._command`), with a fake
`module_ask`."""

import asyncio

import pytest

import vector2._engine as engine
from vector2 import _loop
from vector2.errors import StartupError


class FakeApp:
    def __init__(self):
        self.events = []
        self._once_hours = 24

    def _open_modules(self):
        self.events.append("open")

    def _close_modules(self):
        self.events.append("close")

    def _once(self):
        return []

    def _locked(self):
        return []

    def _lock_refusal(self, entry):
        return None

    def _use_rules(self):
        self.events.append("rules")

    def _units(self):
        return ()

    def _module_starts(self, kind):
        return []


class FakeJobs:
    """Gives the jobs in turn and keeps the answers, as the engine's object does."""

    def __init__(self, *jobs):
        self.jobs = list(jobs)
        self.answers = []

    def next(self):
        return self.jobs.pop(0) if self.jobs else None

    def done(self, code, text):
        self.answers.append((code, text))


def test_each_job_gets_four_arguments_and_the_modules_open_once(monkeypatch):
    app = FakeApp()
    seen = []

    async def fake_ask(service, args, returns, entry):
        seen.append((service, args, returns, entry))
        return 0, "done\n"

    monkeypatch.setattr(engine, "module_ask", fake_ask)
    jobs = FakeJobs(("db.command/1", "", ["migrate"]), ("db.command/1", "logs", ["status"]))
    asyncio.run(_loop._command(app, jobs, "/shop", "dev"), loop_factory=asyncio.SelectorEventLoop)
    assert seen == [
        ("db.command/1", ("", "/shop", ["migrate"], "dev"), None, ""),
        ("db.command/1", ("logs", "/shop", ["status"], "dev"), None, "logs"),
    ]
    assert jobs.answers == [(0, "done\n"), (0, "done\n")]
    assert [one for one in app.events if one != "rules"] == ["open", "close"]


def test_a_failure_becomes_exit_1_and_the_modules_still_close(monkeypatch):
    app = FakeApp()

    async def failing_ask(service, args, returns, entry):
        raise RuntimeError("the entry is not known")

    monkeypatch.setattr(engine, "module_ask", failing_ask)
    jobs = FakeJobs(("db.command/1", "", []))
    asyncio.run(_loop._command(app, jobs, "/shop", "dev"), loop_factory=asyncio.SelectorEventLoop)
    code, text = jobs.answers[0]
    assert code == 1
    assert text.startswith("error: ")
    assert [one for one in app.events if one != "rules"] == ["open", "close"]


class UnpreparedApp(FakeApp):
    """A module whose `prepare` service fails, such as one that cannot load its tables."""

    def _module_starts(self, kind):
        return [("jobs", "jobs.load/1")]

    async def _module_start(self, module, service):
        raise RuntimeError("the table is not allowed")


def test_a_module_that_cannot_prepare_stops_the_command_and_nothing_runs():
    app = UnpreparedApp()
    jobs = FakeJobs(("db.command/1", "", ["start"]))
    with pytest.raises(StartupError, match="jobs cannot start: the table is not allowed"):
        asyncio.run(_loop._command(app, jobs, "/shop", "release"), loop_factory=asyncio.SelectorEventLoop)
    assert jobs.answers == []
    assert [one for one in app.events if one != "rules"] == ["open", "close"]
