"""What `@agent` refuses when the class is made."""

import sys
from pathlib import Path

import pytest

import vector2

_ROOT = Path(__file__).resolve().parents[3]
_AGENTS = _ROOT / "modules/ai/agents/python/vector2"
if str(_AGENTS) not in vector2.__path__:
    vector2.__path__.append(str(_AGENTS))
    sys.modules.pop("vector2.agents", None)

from vector2 import StartupError  # noqa: E402
from vector2.agents import Agent, Memory, agent  # noqa: E402


def test_a_body_with_code_is_refused():
    async def ask(self, question: str) -> Agent:
        return self.answer(question)

    with pytest.raises(StartupError, match="empty body"):
        agent("Help.")(ask)


def test_memory_is_a_typed_class_and_off_without_it():
    class Help:
        @agent("Help.", memory=Memory(recall=5))
        async def ask(self, question: str) -> Agent:
            ...

        @agent("Help.")
        async def plain(self, question: str) -> Agent:
            ...

    assert Help._agent_ask.__vector_work__[1].memory == 5
    assert Help._agent_plain.__vector_work__[1].memory == 0

    async def ask(self, question: str) -> Agent:
        ...

    with pytest.raises(StartupError, match="recall"):
        agent("Help.", memory=Memory(recall=0))(ask)


def test_one_text_is_not_a_list_of_tools():
    async def ask(self, question: str) -> Agent:
        ...

    with pytest.raises(StartupError, match="list of names"):
        agent("Help.", tools="Orders.get")(ask)


def test_the_class_gets_a_route_and_a_marked_declaration():
    class Help:
        @agent("Help.", tools=["Orders.get"])
        async def ask(self, question: str) -> Agent:
            ...

    module, options = Help._agent_ask.__vector_work__
    assert module == "agents"
    assert options.name.endswith("Help.ask") and options.tools == ("Orders.get",)
    assert hasattr(Help.ask, "__vector_operation__")
