"""The coroutine of `vector2 NAME` (`vector2._loop._command`), with a fake
`module_ask`. Written, not run: the owner runs the tests after all code is written."""

import asyncio

import pytest

import vector2._engine as engine
from vector2 import _loop


class FakeApp:
    def __init__(self):
        self.events = []

    def _open_modules(self):
        self.events.append("open")

    def _close_modules(self):
        self.events.append("close")

    def _units(self):
        return ()


def test_the_service_gets_four_arguments_and_the_entry_names_the_module(monkeypatch):
    app = FakeApp()
    seen = {}

    async def fake_ask(service, args, returns, entry):
        seen.update(service=service, args=args, returns=returns, entry=entry)
        return 0, "done\n"

    monkeypatch.setattr(engine, "module_ask", fake_ask)
    code, text = asyncio.run(
        _loop._command(app, "db.command/1", "logs", ["status"], "/shop", "dev")
    )
    assert (code, text) == (0, "done\n")
    assert seen["service"] == "db.command/1"
    assert seen["args"] == ("logs", "/shop", ["status"], "dev")
    assert seen["returns"] is None
    assert seen["entry"] == "logs"
    assert app.events == ["open", "close"]


def test_a_failure_becomes_exit_1_and_the_modules_still_close(monkeypatch):
    app = FakeApp()

    async def failing_ask(service, args, returns, entry):
        raise RuntimeError("the entry is not known")

    monkeypatch.setattr(engine, "module_ask", failing_ask)
    code, text = asyncio.run(_loop._command(app, "db.command/1", "", [], "/shop", "dev"))
    assert code == 1
    assert text.startswith("error: ")
    assert app.events == ["open", "close"]


@pytest.mark.parametrize("words", [[], ["status", "--approve", "abc"]])
def test_words_pass_through_unchanged(monkeypatch, words):
    app = FakeApp()
    seen = {}

    async def fake_ask(service, args, returns, entry):
        seen["words"] = args[2]
        return 0, ""

    monkeypatch.setattr(engine, "module_ask", fake_ask)
    asyncio.run(_loop._command(app, "db.command/1", "", words, "/shop", "dev"))
    assert seen["words"] == words
