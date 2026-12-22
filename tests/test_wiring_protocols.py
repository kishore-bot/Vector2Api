"""Agent card and NLWeb units plan at startup with the paths and types they promise.

Not run in the session that wrote them (the no-run rule for the speed-test window). Run `pytest tests/test_wiring_protocols.py`.
"""

import pytest

from vector2 import StartupError
from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.protocols.agent_card import AgentCard, AgentSkill, agent_card_unit
from vector2.protocols.nlweb import AskAnswer, AskRequest, nlweb_unit
from vector2.rag import Rag


def plan(*units, provide=()):
    return compile_units(Graph(units, provide))


def card(**overrides):
    fields = {"name": "Demo", "description": "Demo agent", "url": "https://agent.example/a2a",
              "version": "1.0.0", "skills": [AgentSkill(id="ask", name="Ask")]}
    return AgentCard(**(fields | overrides))


def test_agent_card_is_public_at_the_well_known_path():
    (op,) = plan(agent_card_unit(card()))
    assert op.path == "/.well-known/agent-card.json"
    assert op.public is True
    assert op.method == "GET"


def test_agent_card_refuses_plain_http_to_a_remote_host():
    with pytest.raises(StartupError, match="https"):
        card(url="http://agent.example/a2a")


def test_agent_card_allows_http_on_loopback():
    card(url="http://127.0.0.1:8080/a2a")


def test_agent_card_needs_a_name():
    with pytest.raises(StartupError, match="name"):
        card(name=" ")


def test_agent_card_unit_refuses_a_plain_dict():
    with pytest.raises(StartupError, match="AgentCard"):
        agent_card_unit({"name": "Demo"})


def test_nlweb_ask_is_a_post_under_the_unit_path():
    (op,) = plan(nlweb_unit(), provide=[Rag.__new__(Rag)])
    assert op.path == "/nlweb/ask"
    assert op.method == "POST"


def test_nlweb_request_and_answer_are_typed():
    assert AskRequest(query="hello").top_k == 5
    assert AskAnswer(query="hello").results == []
