"""P54 NLWeb ask: one operation over the RAG search, through the shared policy, with limits."""

from types import SimpleNamespace

import pytest

from protocol_fixtures import ALICE, NOBODY, READER
from vector2 import Caller
from vector2.protocols.nlweb import ASK, MAX_TEXT, ask_operation
from vector2.protocols.policy import Policy, PolicyDenied

SEARCHER = Caller("blue", "sam", ("rag:search",))


class FakeRag:
    def __init__(self, text="quoted text"):
        self.calls = []
        self._text = text

    async def search(self, text, *, top_k=5):
        self.calls.append((text, top_k))
        return [SimpleNamespace(document="guide.md", index=0, text=self._text, distance=0.1234567891)]


def policy_for(rag):
    return Policy([ask_operation(rag.search)])


async def test_ask_returns_bounded_results_from_the_search():
    rag = FakeRag()
    result = await policy_for(rag).invoke("nlweb", ASK, {"query": "  refunds? "}, SEARCHER)
    assert result["query"] == "refunds?"
    assert result["results"] == [{"document": "guide.md", "index": 0, "text": "quoted text", "distance": 0.123457}]
    assert rag.calls == [("refunds?", 5)]


async def test_ask_truncates_long_passages_and_honours_top_k():
    rag = FakeRag(text="y" * 5000)
    result = await policy_for(rag).invoke("nlweb", ASK, {"query": "q", "top_k": 3}, SEARCHER)
    assert len(result["results"][0]["text"]) == MAX_TEXT
    assert rag.calls == [("q", 3)]


async def test_ask_needs_the_search_permission_and_the_nlweb_protocol():
    policy = policy_for(FakeRag())
    with pytest.raises(PolicyDenied) as no_permission:
        await policy.invoke("nlweb", ASK, {"query": "q"}, READER)
    assert no_permission.value.code == "E_NOT_FOUND"
    with pytest.raises(PolicyDenied) as wrong_protocol:
        await policy.invoke("jsonrpc", ASK, {"query": "q"}, SEARCHER)
    assert wrong_protocol.value.code == "E_NOT_FOUND"
    with pytest.raises(PolicyDenied):
        await policy.invoke("nlweb", ASK, {"query": "q"}, NOBODY)


async def test_ask_limits_the_query_and_the_result_count():
    policy = policy_for(FakeRag())
    bad = [
        {"query": "   "},
        {"query": "x" * 501},
        {"query": "q", "top_k": 0},
        {"query": "q", "top_k": 11},
        {"query": "q", "top_k": True},
        {"top_k": 2},
        {"query": "q", "site": "other"},
    ]
    for arguments in bad:
        with pytest.raises(PolicyDenied) as denied:
            await policy.invoke("nlweb", ASK, arguments, SEARCHER)
        assert denied.value.code == "E_VALIDATION", arguments

